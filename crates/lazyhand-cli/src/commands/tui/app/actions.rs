use anyhow::{Context, Result, bail, ensure};
use lazyhand_format::ParamType;
use lazyhand_telemetry::read_events;

use super::super::{
    catalog::{self, Catalog},
    drafts,
    keymap::{self, Action},
    layout::Focus,
    modals::Menu,
    next,
    panes::{Document, Viewport},
};
use super::{App, Effect, Loaded, Overlay};
use crate::commands::graph;

impl App {
    pub(in super::super) fn paste(&mut self, text: &str) {
        if let Some(prompt) = self.prompt_mut() {
            prompt.paste(text);
        } else if self.picker().is_none()
            && let Some(editor) = self.inputs.editor()
        {
            editor.insert(text);
        }
    }

    pub(in super::super) fn dispatch(&mut self, action: Action) -> Result<Effect> {
        use Action::*;
        if action == Interrupt {
            if let Some(live) = &self.live
                && !live.cancel.is_cancelled()
            {
                live.cancel.cancel();
                self.overlay = None;
                self.status = if live.owned {
                    "Cancelling".into()
                } else {
                    "Leaving".into()
                };
                return Ok(Effect::None);
            }
            return Ok(Effect::Quit);
        }
        if self.loading.is_some() {
            return Ok(Effect::None);
        }
        self.notice.clear();
        match self.overlay.take() {
            Some(Overlay::Prompt(mut prompt)) => {
                if let Some(answer) = prompt.handle(action) {
                    let _ = prompt.reply.send(answer);
                } else {
                    self.overlay = Some(Overlay::Prompt(prompt));
                }
                return Ok(Effect::None);
            }
            Some(Overlay::Node(mut scroll)) => {
                match action {
                    Back => {}
                    Page(delta) => {
                        scroll.pages(delta);
                        self.overlay = Some(Overlay::Node(scroll));
                    }
                    _ => self.overlay = Some(Overlay::Node(scroll)),
                }
                return Ok(Effect::None);
            }
            Some(Overlay::Picker(mut picker)) => match action {
                Back => return Ok(Effect::None),
                Accept if matches!(picker.menu, Menu::Commands(_)) => {
                    if let Some(command) = picker.command() {
                        return self.dispatch(command);
                    }
                    self.overlay = Some(Overlay::Picker(picker));
                    return Ok(Effect::None);
                }
                Accept => return self.choose(picker.menu, picker.choice),
                _ => {
                    picker.navigate(action, &self.catalog);
                    self.overlay = Some(Overlay::Picker(picker));
                    return Ok(Effect::None);
                }
            },
            overlay => {
                self.overlay = overlay;
            }
        }
        if self.inputs.editing() {
            match action {
                Back => self.inputs.blur(),
                Accept if self.inputs.last() => self.start()?,
                Accept | Next => self.inputs.advance(true),
                Previous => self.inputs.advance(false),
                Edit(edit) => {
                    if let Some(editor) = self.inputs.editor() {
                        editor.edit(edit);
                    }
                }
                _ => {}
            }
            return Ok(Effect::None);
        }
        self.navigate(action)
    }

    fn scroll(&mut self) -> &mut Viewport {
        match &mut self.overlay {
            Some(Overlay::Document(doc)) => &mut doc.scroll,
            _ => self.activity.scroll(self.view.showing_details()),
        }
    }

    fn navigate(&mut self, action: Action) -> Result<Effect> {
        use Action::*;
        if self.catalog.items.iter().any(|item| item.remote.is_some())
            && matches!(
                action,
                Inspector | EditFile | Review | Promote | Discard | Target
            )
        {
            self.notice = "Not available while connected to a daemon".into();
            return Ok(Effect::None);
        }
        match action {
            Back if self.doc().is_some() => self.overlay = None,
            Next | Previous if self.doc().is_some() => {
                if let Some(doc) = self.doc_mut() {
                    doc.switch(action == Next);
                }
            }
            Back if self.view.zoom => self.view.zoom = false,
            Back if self.view.showing_details() => self.view.close_details(),
            Back if self.view.replay => self.select(self.catalog.index),
            Back => self.view.focus = Focus::Browse,
            Commands => {
                let mut commands = keymap::bindings(self);
                commands.retain(|b| b.action != Commands);
                self.show(Menu::Commands(commands));
            }
            FocusNext | FocusPrevious => self.view.cycle(action == FocusNext, self.live.is_some()),
            Zoom => self.view.toggle_zoom(),
            Resize(delta) => self.view.resize(delta),
            Sidebar => self.view.toggle_sidebar(self.live.is_some()),
            Details => self.view.toggle_details(),
            Graph => self.workflow.toggle_view(),
            Canvas => self.workflow.toggle_canvas(),
            InspectNode => {
                self.workflow.inspect();
                self.overlay = Some(Overlay::Node(Viewport::default()));
            }
            Scale(more) => self.workflow.zoom(more),
            Pan(x, y) => self.workflow.pan(x, y),
            Fold => self.workflow.toggle_children(),
            GraphLine(n) if self.workflow.canvas() && self.view.focus != Focus::Workflow => {
                self.view.focus = Focus::Workflow;
                self.workflow.select(0, n);
            }
            GraphLine(n) => self.workflow.select(n, 0),
            Line(n) if self.doc().is_none() && self.view.focus == Focus::Workflow => {
                self.workflow.select(0, n)
            }
            Page(n) if self.doc().is_none() && self.view.focus == Focus::Workflow => {
                self.workflow.page(n)
            }
            Line(n) => self.scroll().lines(n),
            Page(n) => self.scroll().pages(n),
            Follow => {
                self.workflow.follow();
                self.activity.scroll(self.view.showing_details()).follow();
            }
            _ if self.live.is_some() => {}
            Quit => return Ok(Effect::Quit),
            Switch(forward) => {
                self.select(next(self.catalog.index, self.catalog.items.len(), forward))
            }
            Reload => self.reload()?,
            Harnesses | Promote | Discard | EditFile | Target | Review | Inspector | History
            | Run
                if self.catalog.items.is_empty() =>
            {
                self.notice =
                    "No harness loaded · create one with lazyhand new <name>, or open a workspace"
                        .into();
            }
            Harnesses => {
                self.catalog.selected()?;
                let mut picker = super::Picker::new(Menu::Harnesses);
                picker.choice = self.catalog.index;
                self.overlay = Some(Overlay::Picker(picker));
            }
            Promote | Discard if self.catalog.selected()?.draft => {
                self.show(Menu::Confirm {
                    promote: action == Promote,
                });
            }
            EditFile => self.show(Menu::Edit),
            Target => {
                let other: Vec<_> = (0..self.catalog.items.len())
                    .filter(|i| *i != self.catalog.index)
                    .collect();
                ensure!(!other.is_empty(), "No other workspace harnesses");
                self.show(Menu::Actions(other));
            }
            Review => {
                let item = self.catalog.selected()?;
                ensure!(item.draft, "Select a draft to review");
                let ws = self.catalog.workspace.clone().context("not a workspace")?;
                let dir = item.dir.clone();
                self.load(move || {
                    Ok(Loaded::Document(Document::draft(drafts::review(
                        &ws, &dir,
                    )?)))
                });
            }
            Inspector | History => {
                #[cfg(feature = "remote")]
                if action == History
                    && let Some(client) = self.remote.clone()
                {
                    let harness = self
                        .catalog
                        .selected()?
                        .remote
                        .as_ref()
                        .context("not a remote harness")?
                        .id
                        .clone();
                    self.load_async(async move {
                        let mut runs = Vec::new();
                        for record in client.runs().await? {
                            if record.harness != harness {
                                continue;
                            }
                            runs.push(catalog::Run {
                                path: Default::default(),
                                label: format!("{}  {}", record.status, record.id),
                                summary: record.id.clone(),
                                error: record.error,
                                remote_id: Some(record.id),
                            });
                        }
                        ensure!(!runs.is_empty(), "No daemon runs for {harness}");
                        Ok(Loaded::Runs(runs))
                    });
                    return Ok(Effect::None);
                }
                let pkg = self.catalog.selected()?.load()?;
                let catalog = Catalog::discover(pkg.root.as_std_path())?;
                let provider = self.args.provider.clone();
                self.load(move || {
                    if action == Inspector {
                        Ok(Loaded::Document(Document::inspector(catalog::inspect(
                            &pkg,
                            &catalog,
                            provider.as_deref(),
                        )?)))
                    } else {
                        let runs = catalog.history(&pkg, usize::MAX)?;
                        ensure!(!runs.is_empty(), "No saved runs for {}", pkg.manifest.name);
                        Ok(Loaded::Runs(runs))
                    }
                });
            }
            Run if self.inputs.has_fields() => self.inputs.focus(),
            Run => self.start()?,
            _ => {}
        }
        Ok(Effect::None)
    }

    fn choose(&mut self, menu: Menu, choice: usize) -> Result<Effect> {
        if self.catalog.items.is_empty() {
            self.notice =
                "No harness loaded · create one with lazyhand new <name>, or open a workspace"
                    .into();
            return Ok(Effect::None);
        }
        let item = self.catalog.selected()?;
        match menu {
            Menu::Harnesses => self.select(choice),
            Menu::Edit => {
                let path = if choice == 1 {
                    item.dir.join("manifest.yaml")
                } else if item.dir.join("harness.lua").is_file() {
                    item.dir.join("harness.lua")
                } else {
                    item.dir.join("workflow.lua")
                };
                return Ok(Effect::Edit(path));
            }
            Menu::Actions(items) => {
                let runner = items[choice];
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
                let name = &names[choice];
                let pkg = self.catalog.items[runner].load()?;
                let Some(spec) = pkg.manifest.inputs.get(name) else {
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
                self.inputs.prefill(name, value)?;
            }
            Menu::Runs(runs) => {
                let run = &runs[choice];
                #[cfg(feature = "remote")]
                if let Some(id) = run.remote_id.clone() {
                    return self.follow_remote(id).map(|()| Effect::None);
                }
                let events = read_events(&run.path)?;
                self.workflow
                    .reset(Some(graph::load_graph(&item.load()?, true)?));
                self.activity = Default::default();
                self.activity.detail(run.label.clone());
                self.view.close_details();
                self.view.replay = true;
                self.view.focus = Focus::Workflow;
                for event in &events {
                    self.event(event);
                }
                if let Some(error) = &run.error {
                    self.activity.error(error.clone());
                }
                self.activity.detail(run.summary.clone());
            }
            Menu::Confirm { promote } => {
                let ws = self.catalog.workspace.clone().context("not a workspace")?;
                let dir = item.dir.clone();
                if promote {
                    let reviewed = self
                        .doc()
                        .and_then(Document::review)
                        .context("review required")?
                        .clone();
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
            Menu::Commands(_) => unreachable!("commands are dispatched directly"),
        }
        Ok(Effect::None)
    }
}
