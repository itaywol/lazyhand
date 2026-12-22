use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use camino::Utf8PathBuf;
use lazyhand_format::{ParamType, WorkflowPackage, Workspace, is_workflow_dir};
use lazyhand_runtime::{DEFAULT_DEBOUNCE_MS, is_ignored_watch_path};
use notify::RecursiveMode;
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::snapshot::content_hash;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrustState {
    #[default]
    Trusted,
    Quarantined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootSource {
    Config,
    Runtime,
}

#[derive(Debug, Clone)]
pub struct WatchedRoot {
    pub id: String,
    pub path: PathBuf,
    pub trust: TrustState,
    pub source: RootSource,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogEntry {
    pub id: String,
    pub root: String,
    pub name: String,
    pub description: Option<String>,
    pub inputs: Value,
    pub trust: TrustState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_error: Option<String>,
    pub content_hash: String,
    #[serde(skip)]
    pub dir: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub entries: Vec<CatalogEntry>,
}

#[derive(Debug)]
pub enum ResolveError {
    NotFound,
    Ambiguous(Vec<String>),
}

enum WatchCmd {
    Rescan,
    Rewatch,
}

struct RegistryInner {
    catalog: RwLock<Arc<Catalog>>,
    roots: RwLock<Vec<WatchedRoot>>,
    state_dir: PathBuf,
    cmd_tx: mpsc::UnboundedSender<WatchCmd>,
}

pub struct WorkflowRegistry {
    inner: Arc<RegistryInner>,
    task: JoinHandle<()>,
}

impl Drop for WorkflowRegistry {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl WorkflowRegistry {
    pub fn start(roots: Vec<WatchedRoot>, state_dir: PathBuf) -> Result<Self, String> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let inner = Arc::new(RegistryInner {
            catalog: RwLock::new(Arc::new(Catalog::default())),
            roots: RwLock::new(roots),
            state_dir,
            cmd_tx,
        });
        inner.rescan();
        let paths = inner.root_paths();
        let debouncer = build_debouncer(&paths, &inner.state_dir, inner.cmd_tx.clone())?;
        let task_inner = Arc::clone(&inner);
        let task = tokio::spawn(async move {
            watch_loop(task_inner, cmd_rx, debouncer).await;
        });
        Ok(Self { inner, task })
    }

    pub fn current(&self) -> Arc<Catalog> {
        self.inner.current()
    }

    pub fn roots(&self) -> Vec<WatchedRoot> {
        self.inner.roots()
    }

    pub fn resolve(&self, workflow: &str) -> Result<CatalogEntry, ResolveError> {
        let catalog = self.current();
        if let Some(entry) = catalog.entries.iter().find(|entry| entry.id == workflow) {
            return Ok(entry.clone());
        }
        if workflow.contains('/') {
            return Err(ResolveError::NotFound);
        }
        let mut matches: Vec<CatalogEntry> = catalog
            .entries
            .iter()
            .filter(|entry| entry.name == workflow)
            .cloned()
            .collect();
        matches.sort_by(|left, right| left.id.cmp(&right.id));
        match matches.len() {
            0 => Err(ResolveError::NotFound),
            1 => Ok(matches.remove(0)),
            _ => Err(ResolveError::Ambiguous(
                matches.into_iter().map(|entry| entry.id).collect(),
            )),
        }
    }

    pub fn add_runtime_root(
        &self,
        id: String,
        path: PathBuf,
        trust: TrustState,
    ) -> Result<(), String> {
        if !valid_root_id(&id) {
            return Err(format!("invalid root id `{id}`"));
        }
        if !path.is_dir() {
            return Err(format!("root path `{}` is not a directory", path.display()));
        }
        let path = std::fs::canonicalize(&path)
            .map_err(|err| format!("root path `{}`: {err}", path.display()))?;
        {
            let mut roots = self
                .inner
                .roots
                .write()
                .unwrap_or_else(|err| err.into_inner());
            if roots.iter().any(|root| root.id == id) {
                return Err(format!("root `{id}` already exists"));
            }
            if roots.iter().any(|root| root.path == path) {
                return Err(format!(
                    "root path `{}` is already registered",
                    path.display()
                ));
            }
            roots.push(WatchedRoot {
                id,
                path,
                trust,
                source: RootSource::Runtime,
            });
        }
        self.inner.persist_runtime_roots()?;
        self.inner.rescan();
        let _ = self.inner.cmd_tx.send(WatchCmd::Rewatch);
        Ok(())
    }

    pub fn remove_runtime_root(&self, id: &str) -> Result<(), String> {
        let removed = {
            let mut roots = self
                .inner
                .roots
                .write()
                .unwrap_or_else(|err| err.into_inner());
            let Some(index) = roots.iter().position(|root| root.id == id) else {
                return Err(format!("root `{id}` was not found"));
            };
            if roots[index].source != RootSource::Runtime {
                return Err(format!(
                    "root `{id}` comes from lazyhand.toml and cannot be removed at runtime"
                ));
            }
            roots.remove(index);
            true
        };
        if removed {
            self.inner.persist_runtime_roots()?;
            self.inner.rescan();
            let _ = self.inner.cmd_tx.send(WatchCmd::Rewatch);
        }
        Ok(())
    }

    pub fn reload(&self) -> usize {
        self.inner.rescan();
        self.current().entries.len()
    }
}

impl RegistryInner {
    fn current(&self) -> Arc<Catalog> {
        self.catalog
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    fn roots(&self) -> Vec<WatchedRoot> {
        self.roots
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    fn root_paths(&self) -> Vec<PathBuf> {
        self.roots().into_iter().map(|root| root.path).collect()
    }

    fn rescan(&self) {
        let roots = self.roots();
        let mut entries = Vec::new();
        for root in &roots {
            match scan_root(root) {
                Ok(found) => entries.extend(found),
                Err(err) => tracing::warn!(root = %root.id, "workflow root scan failed: {err}"),
            }
        }
        entries.sort_by(|left, right| left.id.cmp(&right.id));
        let mut unique = Vec::with_capacity(entries.len());
        for entry in entries {
            if unique
                .iter()
                .any(|existing: &CatalogEntry| existing.id == entry.id)
            {
                tracing::warn!(id = %entry.id, "duplicate canonical workflow id");
                continue;
            }
            unique.push(entry);
        }
        *self.catalog.write().unwrap_or_else(|err| err.into_inner()) =
            Arc::new(Catalog { entries: unique });
    }

    fn persist_runtime_roots(&self) -> Result<(), String> {
        let roots = self.roots();
        let persisted: Vec<PersistedRoot> = roots
            .into_iter()
            .filter(|root| root.source == RootSource::Runtime)
            .map(|root| PersistedRoot {
                id: root.id,
                path: root.path.display().to_string(),
                trust: root.trust,
            })
            .collect();
        let path = self.state_dir.join("roots.json");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        }
        let body = serde_json::to_vec_pretty(&RootsFile { roots: persisted })
            .map_err(|err| format!("failed to encode roots.json: {err}"))?;
        crate::fs::write_atomic(&path, &body)
            .map_err(|err| format!("failed to write {}: {err}", path.display()))?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct RootsFile {
    roots: Vec<PersistedRoot>,
}

#[derive(Serialize, Deserialize)]
struct PersistedRoot {
    id: String,
    path: String,
    #[serde(default)]
    trust: TrustState,
}

pub fn load_runtime_roots(state_dir: &Path) -> Result<Vec<WatchedRoot>, String> {
    let path = state_dir.join("roots.json");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    let file: RootsFile = serde_json::from_str(&text)
        .map_err(|err| format!("invalid JSON in {}: {err}", path.display()))?;
    let mut roots = Vec::new();
    for root in file.roots {
        if !valid_root_id(&root.id) {
            return Err(format!(
                "invalid root id `{}` in {}",
                root.id,
                path.display()
            ));
        }
        let path = PathBuf::from(&root.path);
        let path = match std::fs::canonicalize(&path) {
            Ok(path) if path.is_dir() => path,
            _ => {
                tracing::warn!(
                    root = %root.id,
                    path = %path.display(),
                    "skipping runtime root that is not a directory"
                );
                continue;
            }
        };
        if roots
            .iter()
            .any(|existing: &WatchedRoot| existing.path == path)
        {
            tracing::warn!(
                root = %root.id,
                path = %path.display(),
                "skipping runtime root whose directory is already registered"
            );
            continue;
        }
        roots.push(WatchedRoot {
            id: root.id,
            path,
            trust: root.trust,
            source: RootSource::Runtime,
        });
    }
    Ok(roots)
}

pub fn valid_root_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

fn scan_root(root: &WatchedRoot) -> Result<Vec<CatalogEntry>, String> {
    if root.path.join("lazyhand.toml").is_file() {
        let utf8 = Utf8PathBuf::from_path_buf(root.path.clone())
            .map_err(|_| format!("root `{}` path is not UTF-8", root.id))?;
        let workspace = Workspace::at(&utf8);
        let members = workspace.members()?;
        return Ok(members
            .into_iter()
            .map(|member| load_entry(root, &member.dir, &member.name))
            .collect());
    }
    if is_workflow_dir(&root.path) {
        let name = workflow_name(&root.path);
        return Ok(vec![load_entry(root, &root.path, &name)]);
    }
    let mut entries = Vec::new();
    let Ok(read) = std::fs::read_dir(&root.path) else {
        return Ok(entries);
    };
    let mut dirs = Vec::new();
    for entry in read.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || matches!(name.as_str(), "_drafts" | "runs" | "work") {
            continue;
        }
        let path = entry.path();
        if is_workflow_dir(&path) {
            dirs.push((name, path));
        }
    }
    dirs.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, path) in dirs {
        let workflow_name = workflow_name(&path);
        let name = if lazyhand_format::validate_workflow_name(&workflow_name).is_ok() {
            workflow_name
        } else {
            name
        };
        entries.push(load_entry(root, &path, &name));
    }
    Ok(entries)
}

fn workflow_name(dir: &Path) -> String {
    if let Ok(pkg) = load_package(dir) {
        return pkg.manifest.name;
    }
    dir.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("workflow")
        .to_string()
}

fn load_entry(root: &WatchedRoot, dir: &Path, name: &str) -> CatalogEntry {
    let id = format!("{}/{name}", root.id);
    match load_package(dir) {
        Ok(pkg) => {
            let load_error = lazyhand_runtime::check_lua_syntax(&pkg)
                .into_iter()
                .find(|diag| diag.level == lazyhand_format::DiagnosticLevel::Error)
                .map(|diag| diag.message);
            let trust = if root.trust == TrustState::Quarantined || load_error.is_some() {
                TrustState::Quarantined
            } else {
                TrustState::Trusted
            };
            CatalogEntry {
                id,
                root: root.id.clone(),
                name: pkg.manifest.name.clone(),
                description: pkg.manifest.description.clone(),
                inputs: input_schema(&pkg),
                trust,
                load_error,
                content_hash: content_hash(dir),
                dir: dir.to_path_buf(),
            }
        }
        Err(err) => CatalogEntry {
            id,
            root: root.id.clone(),
            name: name.to_string(),
            description: None,
            inputs: json!({"type": "object", "properties": {}, "required": []}),
            trust: TrustState::Quarantined,
            load_error: Some(err),
            content_hash: String::new(),
            dir: dir.to_path_buf(),
        },
    }
}

fn load_package(dir: &Path) -> Result<WorkflowPackage, String> {
    let utf8 = Utf8PathBuf::from_path_buf(dir.to_path_buf())
        .map_err(|_| format!("workflow path `{}` is not UTF-8", dir.display()))?;
    WorkflowPackage::load(&utf8).map_err(|err| err.to_string())
}

fn input_schema(pkg: &WorkflowPackage) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for (name, spec) in &pkg.manifest.inputs {
        let mut property = Map::new();
        if let Some(json_type) = json_type(spec.param_type) {
            property.insert("type".into(), json!(json_type));
        }
        if let Some(description) = &spec.description {
            property.insert("description".into(), json!(description));
        }
        if spec.sensitive {
            property.insert("sensitive".into(), json!(true));
            if spec.default.is_some() {
                property.insert("has_default".into(), json!(true));
            }
        } else if let Some(default) = &spec.default {
            property.insert("default".into(), default.clone());
        }
        if spec.required {
            required.push(Value::String(name.clone()));
        }
        properties.insert(name.clone(), Value::Object(property));
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

fn json_type(ty: ParamType) -> Option<&'static str> {
    match ty {
        ParamType::String | ParamType::Path => Some("string"),
        ParamType::Number => Some("number"),
        ParamType::Integer => Some("integer"),
        ParamType::Boolean => Some("boolean"),
        ParamType::Array => Some("array"),
        ParamType::Object => Some("object"),
        ParamType::Any => None,
    }
}

async fn watch_loop(
    inner: Arc<RegistryInner>,
    mut rx: mpsc::UnboundedReceiver<WatchCmd>,
    mut debouncer: Debouncer<notify::RecommendedWatcher>,
) {
    loop {
        let cmd = {
            let _alive = &debouncer;
            rx.recv().await
        };
        let Some(cmd) = cmd else {
            break;
        };
        match cmd {
            WatchCmd::Rescan => {
                let inner = Arc::clone(&inner);
                let _ = tokio::task::spawn_blocking(move || inner.rescan()).await;
            }
            WatchCmd::Rewatch => {
                let paths = inner.root_paths();
                match build_debouncer(&paths, &inner.state_dir, inner.cmd_tx.clone()) {
                    Ok(next) => debouncer = next,
                    Err(err) => tracing::warn!("failed to rewatch workflow roots: {err}"),
                }
            }
        }
    }
}

fn build_debouncer(
    paths: &[PathBuf],
    state_dir: &Path,
    tx: mpsc::UnboundedSender<WatchCmd>,
) -> Result<Debouncer<notify::RecommendedWatcher>, String> {
    let state_dir = state_dir.to_path_buf();
    let mut debouncer = new_debouncer(
        Duration::from_millis(DEFAULT_DEBOUNCE_MS),
        move |result: DebounceEventResult| {
            if watch_event_matters(&result, &state_dir) {
                let _ = tx.send(WatchCmd::Rescan);
            }
        },
    )
    .map_err(|err| format!("failed to initialize file watcher: {err}"))?;
    for path in paths {
        debouncer
            .watcher()
            .watch(path, RecursiveMode::Recursive)
            .map_err(|err| format!("failed to watch {}: {err}", path.display()))?;
    }
    Ok(debouncer)
}

fn watch_event_matters(result: &DebounceEventResult, state_dir: &Path) -> bool {
    match result {
        Ok(DebouncedEventBatch::Rescan) => true,
        Ok(DebouncedEventBatch::Events(events)) => events
            .iter()
            .any(|event| !event.path.starts_with(state_dir) && !is_ignored_watch_path(&event.path)),
        Ok(_) => true,
        Err(_) => false,
    }
}
