mod edit_files;

use anyhow::{Context, Result, bail, ensure};
use lazyhand_format::ParamType;
use lazyhand_telemetry::read_events;

use super::super::{
    catalog::{self, Catalog},
    commands::COMMANDS,
    drafts,
    keymap::{self, Action},
    layout::Focus,
    modals::{Menu, PaletteEntry},
    next,
    panes::{Document, Viewport},
};
use super::{App, Effect, Loaded, Overlay};
use crate::commands::graph;

impl App {
    pub(in super::super) fn paste(&mut self, text: &str) {
        if let Some(prompt) = self.prompt_mut() {
            prompt.paste(text);
        } else if let Some(form) = self.form_mut() {
            form.paste(text);
        } else if self.picker().is_none() {
            self.inputs.paste(text);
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
        #[cfg(feature = "remote")]
        {
            self.history_loading = None;
        }
        self.notice.clear();
        match self.overlay.take() {
            Some(Overlay::Prompt(mut prompt)) => {
                if action == EditFile
                    && let Some(content) = prompt.plan_content().map(str::to_string)
                {
                    self.pending_text_edit = Some(super::PendingTextEdit::Plan);
                    self.overlay = Some(Overlay::Prompt(prompt));
                    return Ok(Effect::EditText {
                        initial: content,
                        suffix: ".md",
                    });
                }
                if action == EditFile
                    && let Some(input) = prompt.debug_input_json()
                {
                    self.pending_text_edit = Some(super::PendingTextEdit::Debug);
                    self.overlay = Some(Overlay::Prompt(prompt));
                    return Ok(Effect::EditText {
                        initial: input,
                        suffix: ".json",
                    });
                }
                if action == ApplyHint
                    && let Some(content) = prompt.plan_content().map(str::to_string)
                {
                    let path = prompt
                        .plan_path_hint()
                        .map(std::path::PathBuf::from)
                        .unwrap_or_else(|| std::path::PathBuf::from("plans/plan.md"));
                    let saved = path
                        .parent()
                        .map_or(Ok(()), std::fs::create_dir_all)
                        .and_then(|()| std::fs::write(&path, content));
                    match saved {
                        Ok(()) => self.notice = format!("Saved {}", path.display()),
                        Err(err) => {
                            if let Some(plan) = &mut prompt.plan {
                                plan.expanded = false;
                            }
                            self.report_error(format!(
                                "Could not save plan to {}: {err}",
                                path.display()
                            ));
                        }
                    }
                    self.overlay = Some(Overlay::Prompt(prompt));
                    return Ok(Effect::None);
                }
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
                    Line(delta) => {
                        scroll.lines(delta);
                        self.overlay = Some(Overlay::Node(scroll));
                    }
                    _ => self.overlay = Some(Overlay::Node(scroll)),
                }
                return Ok(Effect::None);
            }
            Some(Overlay::Picker(mut picker)) => match action {
                Back => {
                    if matches!(picker.menu, Menu::Edit(_)) {
                        self.reopen_review = false;
                    }
                    return Ok(Effect::None);
                }
                Accept if matches!(picker.menu, Menu::Commands(_)) => {
                    if let Some(command) = picker.command() {
                        return self.dispatch(command);
                    }
                    self.overlay = Some(Overlay::Picker(picker));
                    return Ok(Effect::None);
                }
                Accept => return self.choose(picker.menu, picker.choice),
                EditFile if matches!(picker.menu, Menu::ResumeSteps { .. }) => {
                    let Menu::ResumeSteps { run, steps, .. } = &picker.menu else {
                        unreachable!();
                    };
                    let step = steps.get(picker.choice).cloned().unwrap_or_default();
                    let historic = lazyhand_runtime::load_historic_run(&run.path)
                        .map_err(anyhow::Error::msg)?;
                    let seed = historic
                        .outputs
                        .get(&step)
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    let initial =
                        serde_json::to_string_pretty(&seed).unwrap_or_else(|_| "null".into());
                    self.resume_seed = Some((step.clone(), seed));
                    self.resume_seed_backup = self.resume_seed.clone();
                    self.pending_text_edit = Some(super::PendingTextEdit::ResumeJson);
                    self.overlay = Some(Overlay::Picker(picker));
                    return Ok(Effect::EditText {
                        initial,
                        suffix: ".json",
                    });
                }
                _ => {
                    picker.navigate(action, self.browse_count());
                    self.overlay = Some(Overlay::Picker(picker));
                    return Ok(Effect::None);
                }
            },
            Some(Overlay::Form(mut form)) => {
                if action == Back {
                    return Ok(Effect::None);
                }
                if form.handle(action) {
                    if let Err(err) = self.submit_form(form) {
                        self.report_error(format!("{err:#}"));
                    }
                } else {
                    self.overlay = Some(Overlay::Form(form));
                }
                return Ok(Effect::None);
            }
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
                Page(delta) => self.inputs.pages(delta),
                Line(delta) => self.inputs.scroll(false).lines(delta),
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
        let focus = self.view.active_focus(self.live.is_some());
        if self.remote_selected()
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
            Back if self.view.replay => self.select(self.catalog().index),
            Back => self.view.browse(),
            Commands => {
                let mut entries: Vec<_> = COMMANDS
                    .iter()
                    .map(|command| PaletteEntry {
                        shortcut: "cli".into(),
                        name: command.name.into(),
                        label: command.label.into(),
                        action: command.action,
                    })
                    .collect();
                entries.extend(
                    keymap::bindings(self)
                        .into_iter()
                        .filter(|binding| binding.action != Commands)
                        .map(|binding| PaletteEntry {
                            shortcut: binding.shortcut(),
                            name: String::new(),
                            label: binding.label.into(),
                            action: binding.action,
                        }),
                );
                self.show(Menu::Commands(entries));
            }
            FocusNext | FocusPrevious => {
                self.view.cycle(
                    action == FocusNext,
                    self.live.is_some(),
                    self.graph.loaded(),
                );
                if !self.activity.has_run() {
                    self.activity.scroll(false).follow();
                }
            }
            Cycle(forward) if self.view.focus == Focus::Activity && !self.activity.has_run() => {
                self.view.overview_choice = next(
                    self.view.overview_choice,
                    keymap::overview_actions(self).len(),
                    forward,
                );
                self.activity.scroll(false).follow();
            }
            Accept if self.view.focus == Focus::Activity && !self.activity.has_run() => {
                if let Some(binding) = keymap::overview_actions(self).get(self.view.overview_choice)
                {
                    return self.navigate(binding.action);
                }
            }
            Zoom => {
                self.view.focus = focus;
                self.view.toggle_zoom();
            }
            Resize(delta) => self.view.resize(delta),
            Sidebar => self.view.toggle_sidebar(self.hides_sidebar()),
            Details => self.view.toggle_details(),
            Graph => self.graph.toggle_view(),
            Canvas => self.graph.toggle_canvas(),
            InspectNode => {
                self.graph.inspect();
                self.overlay = Some(Overlay::Node(Viewport::default()));
            }
            Scale(more) => self.graph.zoom(more),
            Pan(x, y) => self.graph.pan(x, y),
            Fold if focus == Focus::Activity => self.activity.fold_selected(None),
            Collapse(collapsed) if focus == Focus::Activity => {
                self.activity.fold_selected(Some(collapsed));
            }
            Fold => self.graph.toggle_children(),
            FoldAll => self.activity.toggle_all(),
            Line(n) if self.doc().is_none() && focus == Focus::Activity => {
                self.activity.select(n, self.view.showing_details());
            }
            GraphLine(n) if self.graph.canvas() && self.view.focus != Focus::Graph => {
                self.view.focus = Focus::Graph;
                self.graph.select(0, n);
            }
            GraphLine(n) => self.graph.select(n, 0),
            Line(n) if self.doc().is_none() && self.view.focus == Focus::Graph => {
                self.graph.select(0, n)
            }
            Page(n) if self.doc().is_none() && self.view.focus == Focus::Graph => {
                self.graph.page(n)
            }
            Page(n) if self.doc().is_none() && self.activity.has_run() => {
                self.activity.page(n, self.view.showing_details())
            }
            Line(n) => self.scroll().lines(n),
            Page(n) => self.scroll().pages(n),
            Follow => {
                self.graph.follow();
                self.activity.follow();
            }
            Mouse => {
                self.mouse.on = !self.mouse.on;
                self.notice = if self.mouse.on {
                    "Mouse on. Hold Shift and drag to select text."
                } else {
                    "Mouse off. Select text with the terminal as usual."
                }
                .into();
            }
            _ if self.live.is_some() => {}
            Quit => return Ok(Effect::Quit),
            Switch(forward) => {
                self.select_flat(next(self.flat_index(), self.browse_count(), forward))
            }
            Collapse(collapsed) => self.set_group_collapsed(collapsed),
            Reload => self.reload()?,
            Check | Test | New | Doctor | AddWorkspace | RemoveWorkspace | Configure | DebugRun
            | Evolve => self.run_command(action)?,
            ApplyHint => self.apply_hint()?,
            Promote | Discard | EditFile | Target | Review | Inspector | History | Run
                if self.catalog().items.is_empty() =>
            {
                if matches!(action, Review | Promote) {
                    self.run_command(action)?;
                } else {
                    self.notice =
                        "No workflow loaded · create or evolve a workflow with Ctrl+P, or open a workspace"
                            .into();
                }
            }
            Workspaces => {
                let mut picker = super::Picker::new(Menu::Workspaces);
                picker.choice = self.flat_index();
                self.overlay = Some(Overlay::Picker(Box::new(picker)));
            }
            Promote if self.catalog().selected()?.draft => {
                if self.reviewed.is_none() && self.doc().and_then(Document::review).is_none() {
                    self.run_command(Action::Promote)?;
                } else {
                    if let Some(review) = self.doc().and_then(Document::review).cloned()
                        && let Ok(item) = self.catalog().selected()
                    {
                        self.reviewed = Some((item.dir.clone(), review));
                    }
                    self.show(Menu::Confirm { promote: true });
                }
            }
            Discard if self.catalog().selected()?.draft => {
                self.show(Menu::Confirm { promote: false });
            }
            EditFile => {
                let dir = self.catalog().selected()?.dir.clone();
                let files = edit_files::collect(&dir)?;
                if self.doc().and_then(Document::review).is_some()
                    || self
                        .doc()
                        .is_some_and(|doc| doc.output_title() == Some("Draft review"))
                {
                    self.reopen_review = true;
                }
                self.show(Menu::Edit(files));
            }
            Target => {
                let other: Vec<_> = (0..self.catalog().items.len())
                    .filter(|i| *i != self.catalog().index && !self.catalog().items[*i].draft)
                    .collect();
                ensure!(!other.is_empty(), "No other workspace workflows");
                self.show(Menu::Actions(other));
            }
            Review | Promote => self.run_command(action)?,
            Inspector | History => {
                #[cfg(feature = "remote")]
                if let Some(meta) = &self.catalog().selected()?.remote {
                    let client = self.catalog().client()?;
                    let workflow = meta.id.clone();
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    self.history_loading = Some(rx);
                    tokio::spawn(async move {
                        let _ = tx.send(catalog::history::remote(&client, &workflow).await);
                    });
                    return Ok(Effect::None);
                }
                let pkg = self.catalog().selected()?.load()?;
                let catalog = Catalog {
                    root: self.catalog().root.clone(),
                    workspace: self.catalog().workspace.clone(),
                    standalone_trace: self.catalog().standalone_trace.clone(),
                    ..Catalog::default()
                };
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
            Run if self.selected_is_draft() => {
                self.notice = "Drafts must be reviewed and promoted before execution".into();
            }
            Run if self.inputs.has_fields() => {
                self.clear_resume();
                self.inputs.focus();
            }
            Run => {
                self.clear_resume();
                self.start()?;
            }
            _ => {}
        }
        Ok(Effect::None)
    }

    fn choose(&mut self, menu: Menu, choice: usize) -> Result<Effect> {
        if matches!(menu, Menu::Workspaces) {
            self.select_flat(choice);
            return Ok(Effect::None);
        }
        if matches!(menu, Menu::Drafts { .. }) {
            return self.choose_draft(menu, choice);
        }
        if matches!(menu, Menu::RunPromoted) {
            if choice == 0 {
                self.clear_resume();
                self.run_dir = self.launch_dir.clone();
                self.run_dir_explicit = true;
                self.sync_run_target();
                if self.inputs.has_fields() {
                    self.inputs.focus();
                } else {
                    self.start()?;
                }
            }
            return Ok(Effect::None);
        }
        if self.catalog().items.is_empty() {
            self.notice =
                "No workflow loaded · create or evolve a workflow with Ctrl+P, or open a workspace"
                    .into();
            return Ok(Effect::None);
        }
        let item = self.catalog().selected()?;
        match menu {
            Menu::Workspaces => unreachable!("workspaces are handled first"),
            Menu::Edit(files) => {
                let (label, path) = files.get(choice).context("edit file selection")?;
                let path = edit_files::validate(&item.dir, path)
                    .with_context(|| format!("cannot edit `{label}`"))?;
                self.reviewed = None;
                return Ok(Effect::Edit(path));
            }
            Menu::Actions(items) => {
                let runner = items[choice];
                let pkg = self.catalog().items[runner].load()?;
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
                    "This workflow has no input accepting a workflow name or path"
                );
                self.show(Menu::Inputs { runner, names });
            }
            Menu::Inputs { runner, names } => {
                let name = &names[choice];
                let pkg = self.catalog().items[runner].load()?;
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
                let run = runs[choice].clone();
                self.show(Menu::RunHistory { run });
            }
            Menu::RunHistory { run } => {
                self.apply_history_choice(run, choice)?;
            }
            Menu::ResumeSteps {
                run,
                steps,
                drifted,
            } => {
                let from_step = steps[choice].clone();
                if drifted {
                    let pkg = self.catalog().selected()?.load()?;
                    let historic = lazyhand_runtime::load_historic_run(&run.path)
                        .map_err(anyhow::Error::msg)?;
                    let current =
                        lazyhand_runtime::current_step_names(&pkg).map_err(anyhow::Error::msg)?;
                    self.show(Menu::ResumeMap {
                        run,
                        from_step,
                        historic: historic.steps,
                        current,
                        mapped: Vec::new(),
                    });
                } else {
                    self.start_resume(run, from_step, Vec::new())?;
                }
            }
            Menu::ResumeMap {
                run,
                from_step,
                historic,
                current,
                mapped,
            } => {
                let historic_step = historic
                    .get(choice)
                    .cloned()
                    .context("historic step selection")?;
                self.show(Menu::ResumeTarget {
                    run,
                    from_step,
                    historic_step,
                    current,
                    mapped,
                    remaining: historic
                        .into_iter()
                        .enumerate()
                        .filter(|(index, _)| *index != choice)
                        .map(|(_, step)| step)
                        .collect(),
                });
            }
            Menu::ResumeTarget {
                run,
                from_step,
                historic_step,
                current,
                mut mapped,
                remaining,
            } => {
                let target = current
                    .get(choice)
                    .cloned()
                    .context("current step selection")?;
                mapped.push((historic_step, target));
                if remaining.is_empty() {
                    self.start_resume(run, from_step, mapped)?;
                } else {
                    self.show(Menu::ResumeMap {
                        run,
                        from_step,
                        historic: remaining,
                        current,
                        mapped,
                    });
                }
            }
            Menu::Confirm { promote } => {
                let ws = self
                    .catalog()
                    .workspace
                    .clone()
                    .context("not a workspace")?;
                let dir = item.dir.clone();
                if promote {
                    let (reviewed_dir, reviewed) =
                        self.reviewed.clone().context("review required")?;
                    ensure!(reviewed_dir == dir, "review required");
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
            Menu::Drafts { .. } => unreachable!("drafts are handled first"),
            Menu::RunPromoted => unreachable!("promoted run is handled first"),
        }
        Ok(Effect::None)
    }

    pub(in super::super) fn apply_history_choice(
        &mut self,
        run: super::Run,
        choice: usize,
    ) -> Result<()> {
        if choice == 0 {
            #[cfg(feature = "remote")]
            if let Some(id) = run.remote_id.clone() {
                return self.follow_remote(id);
            }
            let item = self.catalog().selected()?;
            let events = read_events(&run.path)?;
            self.graph
                .reset(Some(graph::load_graph(&item.load()?, true)?));
            self.activity = Default::default();
            self.activity.detail(run.label.clone());
            self.view.close_details();
            self.view.replay = true;
            self.view.focus = Focus::Graph;
            for event in &events {
                self.event(event);
            }
            self.activity.detail(run.summary);
            if let Some(error) = run.error {
                self.view.focus = Focus::Activity;
                self.report_error(error);
            }
            return Ok(());
        }
        if let Some(authoring) = run.authoring.as_deref() {
            let planning = match choice {
                1 => None,
                2 => Some(
                    authoring
                        .paused_plan
                        .as_deref()
                        .context("No paused plan in this run")?,
                ),
                _ => anyhow::bail!("Authoring cannot resume from a saved step"),
            };
            let target = run
                .run_dir
                .as_deref()
                .context("Missing authoring project in trace")?;
            let task = run
                .inputs
                .as_ref()
                .and_then(|inputs| inputs.get("task"))
                .filter(|value| value.is_string())
                .and_then(lazyhand_telemetry::reusable_input_text)
                .filter(|text| !text.contains("[redacted]"));
            return self.retry_evolve(
                authoring,
                target,
                task.as_deref().unwrap_or_default(),
                planning,
            );
        }
        self.restore_run_dir(run.run_dir.as_ref())?;
        if let Some(inputs) = &run.inputs {
            self.inputs.prefill_recorded(inputs);
        }
        if choice == 2 {
            self.clear_resume();
            if self.inputs.has_fields() {
                self.inputs.focus();
            }
            self.notice = "Edit inputs, then run".into();
            return Ok(());
        }
        if choice == 3 {
            let pkg = self.catalog().selected()?.load()?;
            let historic =
                lazyhand_runtime::load_historic_run(&run.path).map_err(anyhow::Error::msg)?;
            let current = lazyhand_runtime::current_step_names(&pkg).map_err(anyhow::Error::msg)?;
            let drifted = historic.hash.as_deref()
                != Some(
                    lazyhand_runtime::current_workflow_hash(&pkg)
                        .map_err(anyhow::Error::msg)?
                        .as_str(),
                )
                || historic.steps != current;
            self.show(Menu::ResumeSteps {
                run,
                steps: current,
                drifted,
            });
            return Ok(());
        }
        self.clear_resume();
        self.start()
    }

    fn start_resume(
        &mut self,
        run: super::Run,
        from_step: String,
        inject: Vec<(String, String)>,
    ) -> Result<()> {
        self.restore_run_dir(run.run_dir.as_ref())?;
        self.args.resume = Some(run.path.display().to_string());
        self.args.from_step = Some(from_step);
        self.args.inject = inject
            .into_iter()
            .map(|(from, to)| format!("{from}={to}"))
            .collect();
        self.start()
    }

    fn choose_draft(&mut self, menu: Menu, choice: usize) -> Result<Effect> {
        let Menu::Drafts { promote, drafts } = menu else {
            unreachable!("drafts menu");
        };
        let index = *drafts.get(choice).context("draft selection")?;
        self.select(index);
        self.pending_promote = promote;
        self.run_command(Action::Review)?;
        Ok(Effect::None)
    }
}
