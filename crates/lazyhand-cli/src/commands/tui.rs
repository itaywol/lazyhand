mod catalog;
mod drafts;
mod session;
mod terminal;
#[cfg(test)]
mod tests;
mod ui;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use lazyhand_format::{GraphView, HarnessPackage, ParamType};
use lazyhand_policy::{InputKind, InteractionPayload};
use lazyhand_telemetry::{EventKind, GraphProjector, WorkflowEvent, read_events};
use tokio::sync::{mpsc::error::TryRecvError, oneshot};
use zeroize::Zeroizing;

use crate::commands::{graph, run::RunArgs};
use crate::inputs::parse_cli_inputs;
use catalog::{Catalog, Run};
use session::{Live, Prompt, Update};

#[derive(Args)]
pub(crate) struct TuiArgs {
    /// Workspace, member, draft, or standalone harness directory.
    path: Option<PathBuf>,
}

pub(super) fn execute(args: TuiArgs) -> Result<ExitCode> {
    open(args.path.as_deref().unwrap_or(Path::new(".")), None)
}

pub(super) fn open(path: &Path, args: Option<RunArgs>) -> Result<ExitCode> {
    let catalog = Catalog::discover(path)?;
    if args.is_some() {
        ensure!(
            lazyhand_format::is_harness_dir(path),
            "{} is not a harness",
            path.display()
        );
    }
    terminal::run(App::new(catalog, args))?;
    Ok(ExitCode::SUCCESS)
}

fn next(index: usize, len: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    (index + if forward { 1 } else { len - 1 }) % len
}

enum Effect {
    None,
    Quit,
    Edit(PathBuf),
}

enum Menu {
    Harnesses,
    Edit,
    Actions(Vec<usize>),
    Inputs { runner: usize, names: Vec<String> },
    Runs(Vec<Run>),
    Confirm { promote: bool },
    Help,
}

struct Document {
    body: String,
    review: bool,
    scroll: u16,
}

enum Loaded {
    Document(Document),
    Runs(Vec<Run>),
    Promoted(PathBuf),
}

struct App {
    catalog: Catalog,
    args: RunArgs,
    pkg: Option<HarnessPackage>,
    provider: String,
    graph: Option<GraphProjector>,
    view: GraphView,
    collapsed: bool,
    graph_scroll: Option<u16>,
    feed: Vec<String>,
    feed_scroll: u16,
    values: Vec<Zeroizing<String>>,
    field: Option<usize>,
    menu: Option<Menu>,
    choice: usize,
    doc: Option<Document>,
    loading: Option<oneshot::Receiver<Result<Loaded>>>,
    live: Option<Live>,
    prompt: Option<Box<Prompt>>,
    status: String,
    notice: String,
    clock: Instant,
}

impl App {
    fn new(catalog: Catalog, args: Option<RunArgs>) -> Self {
        let focus = args.is_some();
        let mut app = Self {
            catalog,
            args: args.unwrap_or_else(|| RunArgs {
                trace: "none".into(),
                events: "none".into(),
                ..Default::default()
            }),
            pkg: None,
            provider: String::new(),
            graph: None,
            view: GraphView::Steps,
            collapsed: false,
            graph_scroll: None,
            feed: vec![],
            feed_scroll: 0,
            values: vec![],
            field: None,
            menu: None,
            choice: 0,
            doc: None,
            loading: None,
            live: None,
            prompt: None,
            status: String::new(),
            notice: String::new(),
            clock: Instant::now(),
        };
        app.select(app.catalog.index);
        if focus && !app.values.is_empty() {
            app.field = Some(0);
        }
        app
    }

    fn select(&mut self, index: usize) {
        self.catalog.index = index;
        self.field = None;
        self.values.clear();
        self.doc = None;
        self.notice.clear();
        self.feed.clear();
        self.feed_scroll = 0;
        self.graph_scroll = None;
        self.status = "Ready".into();
        self.provider.clear();
        self.pkg = None;
        self.graph = None;
        match self.catalog.selected().and_then(|item| item.load()) {
            Ok(pkg) => {
                self.provider = catalog::provider(&pkg, self.args.provider.as_deref());
                self.values = vec![Zeroizing::default(); pkg.manifest.inputs.len()];
                match graph::load_graph(&pkg, true) {
                    Ok(graph) => self.graph = Some(GraphProjector::new(graph)),
                    Err(err) => self.notice = err.to_string(),
                }
                self.pkg = Some(pkg);
            }
            Err(err) => self.notice = err.to_string(),
        }
    }

    fn reload(&mut self) -> Result<()> {
        let start = self
            .catalog
            .selected()
            .map_or(&self.catalog.root, |i| &i.dir);
        self.catalog = Catalog::discover(if start.exists() {
            start
        } else {
            &self.catalog.root
        })?;
        self.select(self.catalog.index);
        Ok(())
    }

    fn load(&mut self, f: impl FnOnce() -> Result<Loaded> + Send + 'static) {
        let (tx, rx) = oneshot::channel();
        self.loading = Some(rx);
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(f());
        });
    }

    fn tick(&mut self) {
        if let Some(rx) = &mut self.loading {
            match rx.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return,
                result => {
                    self.loading = None;
                    match result.context("workspace job interrupted").and_then(|r| r) {
                        Ok(Loaded::Document(doc)) => self.doc = Some(doc),
                        Ok(Loaded::Runs(runs)) => self.show(Menu::Runs(runs)),
                        Ok(Loaded::Promoted(dir)) => match Catalog::discover(&dir) {
                            Ok(c) => {
                                self.catalog = c;
                                self.select(self.catalog.index);
                                self.notice = "Draft promoted".into();
                            }
                            Err(e) => self.notice = e.to_string(),
                        },
                        Err(e) => self.notice = format!("{e:#}"),
                    }
                }
            }
        }
        if self.prompt.as_ref().is_some_and(|p| p.reply.is_closed()) {
            self.prompt = None;
        }
        for _ in 0..512 {
            let Some(live) = self.live.as_mut() else {
                break;
            };
            match live.updates.try_recv() {
                Ok(Update::Event(event)) => self.event(&event),
                Ok(Update::Prompt(prompt)) => {
                    if !prompt.reply.is_closed() {
                        self.prompt = Some(prompt);
                        break;
                    }
                }
                Ok(Update::Done(result)) => {
                    self.live = None;
                    self.prompt = None;
                    match result {
                        Ok((status, error)) => {
                            self.status = format!("{status:?}");
                            if let Some(error) = error {
                                self.feed.push(error);
                            }
                        }
                        Err(e) => {
                            self.status = "Error".into();
                            self.feed.push(format!("{e:#}"));
                        }
                    }
                    self.refresh_members();
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.live = None;
                    self.prompt = None;
                    self.status = "Interrupted".into();
                }
            }
        }
    }

    fn refresh_members(&mut self) {
        if let Ok(item) = self.catalog.selected()
            && let Ok(catalog) = Catalog::discover(&item.dir)
            && catalog
                .selected()
                .is_ok_and(|updated| updated.dir == item.dir)
        {
            self.catalog = catalog;
        }
    }

    fn event(&mut self, event: &WorkflowEvent) {
        if let Some(graph) = &mut self.graph {
            graph.apply(event);
        }
        let d = &event.data;
        let line = match event.event {
            EventKind::OutputMessage | EventKind::LogEmitted => {
                d["message"].as_str().map(str::to_owned)
            }
            EventKind::RunStarted if event.parent_span_id.is_none() => {
                Some(format!("› {}", d["inputs"]))
            }
            EventKind::RunFinished if event.parent_span_id.is_none() => {
                self.status = d["status"].as_str().unwrap_or("Finished").into();
                (!d["outputs"].is_null())
                    .then(|| serde_json::to_string_pretty(&d["outputs"]).unwrap_or_default())
            }
            EventKind::GrantPersisted => Some(format!("Saved grant · {}", d["path"])),
            EventKind::CheckRecorded => Some(format!(
                "{}  {}",
                if d["passed"] == true { "✓" } else { "✗" },
                d["name"]
            )),
            EventKind::ApprovalResolved => Some(format!("Approval · {}", d["outcome"])),
            _ => None,
        };
        if let Some(line) = line {
            self.feed.push(line);
        }
    }

    fn start(&mut self) -> Result<()> {
        let pkg = self.catalog.selected()?.load()?;
        ensure!(
            self.pkg
                .as_ref()
                .is_some_and(|old| old.manifest.inputs == pkg.manifest.inputs),
            "Inputs changed · Esc then r to reload"
        );
        let mut raw = vec![];
        for ((name, spec), value) in pkg.manifest.inputs.iter().zip(&self.values) {
            if value.is_empty() && (spec.default.is_some() || !spec.required) {
                continue;
            }
            ensure!(!value.is_empty(), "{name} is required");
            raw.push(format!("{name}={}", value.as_str()));
        }
        let inputs = parse_cli_inputs(&raw, &pkg).map_err(|err| {
            if pkg.manifest.inputs.values().any(|p| p.sensitive) {
                anyhow::anyhow!("Invalid input · check field types in manifest.yaml")
            } else {
                err
            }
        })?;
        self.graph = Some(GraphProjector::new(graph::load_graph(&pkg, true)?));
        self.graph_scroll = None;
        self.feed_scroll = 0;
        self.notice.clear();
        self.field = None;
        self.values
            .iter_mut()
            .for_each(|s| *s = Zeroizing::default());
        self.status = "Running".into();
        self.live = Some(Live::start(self.args.clone(), pkg, inputs));
        Ok(())
    }

    fn paste(&mut self, text: &str) {
        if let Some(p) = &mut self.prompt {
            if matches!(&p.req.payload, InteractionPayload::UserInput { input, .. } if input.kind == InputKind::Text)
            {
                p.text.push_str(text);
            }
        } else if let Some(i) = self.field {
            self.values[i].push_str(text);
        }
    }

    fn key(&mut self, key: KeyEvent) -> Result<Effect> {
        use KeyCode::{
            BackTab, Backspace, Char, Down, End, Enter, Esc, Left, PageDown, PageUp, Right, Tab, Up,
        };
        let code = key.code;
        if key.modifiers.contains(KeyModifiers::CONTROL) && code == Char('c') {
            if let Some(live) = &self.live
                && !live.cancel.is_cancelled()
            {
                live.cancel.cancel();
                self.prompt = None;
                self.status = "Cancelling".into();
                return Ok(Effect::None);
            }
            return Ok(Effect::Quit);
        }
        if self.loading.is_some()
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return Ok(Effect::None);
        }
        self.notice.clear();
        if let Some(prompt) = &mut self.prompt {
            if let Some(answer) = prompt.key(code)
                && let Some(prompt) = self.prompt.take()
            {
                let _ = prompt.reply.send(answer);
            }
        } else if self.menu.is_some() {
            return self.menu_key(code);
        } else if let Some(i) = self.field {
            match code {
                Esc => self.field = None,
                Tab | BackTab | Up | Down => {
                    self.field = Some(next(i, self.values.len(), matches!(code, Tab | Down)))
                }
                Enter if i + 1 < self.values.len() => self.field = Some(i + 1),
                Enter => self.start()?,
                Backspace => {
                    self.values[i].pop();
                }
                Char(c) => self.values[i].push(c),
                _ => {}
            }
        } else if let Some(doc) = &mut self.doc {
            match code {
                Esc | Char('q') => self.doc = None,
                Up | PageUp => {
                    doc.scroll = doc.scroll.saturating_sub(if code == Up { 1 } else { 8 })
                }
                Down | PageDown => {
                    doc.scroll = doc.scroll.saturating_add(if code == Down { 1 } else { 8 })
                }
                Char('a' | 'n') if doc.review => self.show(Menu::Confirm {
                    promote: code == Char('a'),
                }),
                _ => {}
            }
        } else {
            match code {
                Char('g') => {
                    self.view = match self.view {
                        GraphView::Steps => GraphView::Detailed,
                        GraphView::Detailed => GraphView::Steps,
                    };
                    self.graph_scroll = None;
                }
                Char(' ') => {
                    self.collapsed = !self.collapsed;
                    self.graph_scroll = None;
                }
                Left => {
                    self.graph_scroll =
                        Some(self.graph_scroll.unwrap_or_default().saturating_sub(1))
                }
                Right => {
                    self.graph_scroll =
                        Some(self.graph_scroll.unwrap_or_default().saturating_add(1))
                }
                End => {
                    self.graph_scroll = None;
                    self.feed_scroll = 0;
                }
                PageUp => self.feed_scroll = self.feed_scroll.saturating_add(5),
                PageDown => self.feed_scroll = self.feed_scroll.saturating_sub(5),
                _ if self.live.is_some() => {}
                Char('q') => return Ok(Effect::Quit),
                Up | Down => self.select(next(
                    self.catalog.index,
                    self.catalog.items.len(),
                    code == Down,
                )),
                Char('r') => self.reload()?,
                Char('w') => {
                    self.catalog.selected()?;
                    self.show(Menu::Harnesses);
                    self.choice = self.catalog.index;
                }
                Char('n') if self.catalog.selected()?.draft => {
                    self.show(Menu::Confirm { promote: false });
                }
                Char('e') => self.show(Menu::Edit),
                Char('?') => self.show(Menu::Help),
                Char('x') => {
                    let other: Vec<_> = (0..self.catalog.items.len())
                        .filter(|i| *i != self.catalog.index)
                        .collect();
                    ensure!(!other.is_empty(), "No other workspace harnesses");
                    self.show(Menu::Actions(other));
                }
                Char('d') => {
                    let item = self.catalog.selected()?;
                    ensure!(item.draft, "Select a draft to review");
                    let ws = self.catalog.workspace.clone().context("not a workspace")?;
                    let dir = item.dir.clone();
                    self.load(move || {
                        Ok(Loaded::Document(Document {
                            body: drafts::review(&ws, &dir)?,
                            review: true,
                            scroll: 0,
                        }))
                    });
                }
                Char('i' | 'h') => {
                    let pkg = self.catalog.selected()?.load()?;
                    let catalog = Catalog::discover(pkg.root.as_std_path())?;
                    let provider = self.provider.clone();
                    self.load(move || {
                        if code == Char('i') {
                            Ok(Loaded::Document(Document {
                                body: catalog::inspect(&pkg, &catalog, &provider)?,
                                review: false,
                                scroll: 0,
                            }))
                        } else {
                            let runs = catalog.history(&pkg.manifest.name, usize::MAX)?;
                            ensure!(!runs.is_empty(), "No saved runs for {}", pkg.manifest.name);
                            Ok(Loaded::Runs(runs))
                        }
                    });
                }
                Enter if self.values.is_empty() => self.start()?,
                Enter | Tab => self.field = (!self.values.is_empty()).then_some(0),
                _ => {}
            }
        }
        Ok(Effect::None)
    }

    fn show(&mut self, menu: Menu) {
        self.menu = Some(menu);
        self.choice = 0;
    }

    fn menu_key(&mut self, code: KeyCode) -> Result<Effect> {
        use KeyCode::{Char, Down, Enter, Esc, Up};
        let menu = self.menu.take().context("no menu")?;
        if code == Esc {
            return Ok(Effect::None);
        }
        let len = match &menu {
            Menu::Harnesses => self.catalog.items.len(),
            Menu::Edit => 2,
            Menu::Actions(items) => items.len(),
            Menu::Inputs { names, .. } => names.len(),
            Menu::Runs(runs) => runs.len(),
            Menu::Confirm { .. } | Menu::Help => 0,
        };
        if len > 0 && code != Enter {
            if matches!(code, Up | Down) {
                self.choice = next(self.choice, len, code == Down);
            }
            self.menu = Some(menu);
            return Ok(Effect::None);
        }
        let item = self.catalog.selected()?;
        match menu {
            Menu::Harnesses => self.select(self.choice),
            Menu::Edit => {
                let path = if self.choice == 1 {
                    item.dir.join("manifest.yaml")
                } else if item.dir.join("harness.lua").is_file() {
                    item.dir.join("harness.lua")
                } else {
                    item.dir.join("workflow.lua")
                };
                return Ok(Effect::Edit(path));
            }
            Menu::Actions(items) => {
                let runner = items[self.choice];
                let pkg = self.catalog.items[runner].load()?;
                let names: Vec<_> = pkg
                    .manifest
                    .inputs
                    .iter()
                    .filter(|(_, spec)| {
                        matches!(
                            spec.param_type,
                            ParamType::Path | ParamType::String | ParamType::Any
                        )
                    })
                    .map(|(name, _)| name.clone())
                    .collect();
                ensure!(
                    !names.is_empty(),
                    "This harness has no input accepting a harness name or path"
                );
                self.show(Menu::Inputs { runner, names });
            }
            Menu::Inputs { runner, names } => {
                let name = &names[self.choice];
                let pkg = self.catalog.items[runner].load()?;
                let Some((i, _, spec)) = pkg.manifest.inputs.get_full(name) else {
                    bail!("Inputs changed · reload")
                };
                let value = if spec.param_type == ParamType::Path {
                    item.dir.display().to_string()
                } else if item.draft {
                    format!("_drafts/{}", item.name)
                } else {
                    item.name.clone()
                };
                self.select(runner);
                *self.values.get_mut(i).context("inputs changed")? = Zeroizing::new(value);
                self.field = Some(0);
            }
            Menu::Runs(runs) => {
                let run = &runs[self.choice];
                let events = read_events(&run.path)?;
                self.graph = Some(GraphProjector::new(graph::load_graph(&item.load()?, true)?));
                self.feed = vec![run.label.clone()];
                self.graph_scroll = None;
                self.feed_scroll = 0;
                for event in &events {
                    self.event(event);
                }
                self.feed.extend(run.error.clone());
                self.feed.push(run.summary.clone());
                self.status = format!("Replay · {}", self.status);
            }
            Menu::Confirm { promote } if code == Char('y') => {
                let ws = self.catalog.workspace.clone().context("not a workspace")?;
                let dir = item.dir.clone();
                if promote {
                    let reviewed = self.doc.as_ref().context("review required")?.body.clone();
                    self.load(move || {
                        ensure!(
                            drafts::review(&ws, &dir)? == reviewed,
                            "Draft changed · review again"
                        );
                        drafts::promote(&ws, &dir).map(Loaded::Promoted)
                    });
                } else {
                    drafts::discard(&ws, &dir)?;
                    self.reload()?;
                    self.notice = "Draft discarded".into();
                }
            }
            Menu::Confirm { .. } | Menu::Help => {}
        }
        Ok(Effect::None)
    }
}
