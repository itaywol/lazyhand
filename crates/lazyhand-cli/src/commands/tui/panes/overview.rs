use std::ops::RangeInclusive;

use ratatui::prelude::*;
use ratatui::widgets::{Padding, Paragraph, Wrap};

use super::super::{
    App,
    keymap::{self, Action, Binding},
    layout::Focus,
    mouse::Target,
    project::display_path,
    theme::*,
};

const SUMMARY_CHARS: usize = 200;
const BORDER_ROWS: u16 = 2;
const TEXT_INSET: u16 = 5;
const CHIP_SPANS: usize = 4;

pub(in super::super) struct Overview {
    title: String,
    focused: bool,
    description: Vec<Line<'static>>,
    details: Vec<Line<'static>>,
    info_rows: u16,
    actions: Vec<Line<'static>>,
    bindings: Vec<Binding>,
    interactive: bool,
    mascot: bool,
}

impl Overview {
    pub fn new(app: &App, width: u16, focused: bool) -> Self {
        let interactive = app.overlay.is_none() && !app.inputs.editing() && app.loading.is_none();
        let catalog = app.catalog();
        let text_width = width.saturating_sub(TEXT_INSET);
        let (title, description, mut details) = summary(app);
        details.extend(flow(fields(app), "    ", text_width));
        let info_rows = Paragraph::new([description.clone(), details.clone()].concat())
            .wrap(Wrap { trim: false })
            .line_count(text_width) as u16;
        let bindings = keymap::overview_actions(app);
        let chips = bindings.iter().enumerate().map(|(i, &binding)| {
            let active = focused && i == app.view.overview_choice;
            chip(binding, action_label(app, binding), interactive, active)
        });
        Self {
            title,
            focused,
            description,
            details,
            info_rows,
            actions: flow(chips, "", width.saturating_sub(BORDER_ROWS)),
            bindings,
            interactive,
            mascot: interactive
                && catalog.items.is_empty()
                && !catalog.unavailable
                && !catalog.is_remote(),
        }
    }

    pub fn rows(&self) -> RangeInclusive<u16> {
        let fixed = self.actions.len() as u16 + BORDER_ROWS;
        fixed + self.info_rows.min(1)..=fixed + self.info_rows
    }

    pub fn draw(self, frame: &mut Frame, area: Rect, app: &mut App) {
        let block = panel(self.title, self.focused);
        let inner = block.inner(area);
        let action_rows = self.actions.len() as u16;
        let info_room = if self.interactive {
            inner.height.saturating_sub(action_rows)
        } else {
            inner.height
        };
        let info_rows = self.info_rows.min(info_room);
        let gap = u16::from(info_rows + action_rows < inner.height);
        let info = if info_rows < self.info_rows {
            [self.details, self.description]
        } else {
            [self.description, self.details]
        }
        .concat();
        app.activity.scroll(false).draw(
            frame,
            area,
            block.padding(Padding::new(2, 1, 0, inner.height - info_rows)),
            info,
            0,
        );
        let bar = below(inner, info_rows + gap, action_rows);
        let chosen = self
            .actions
            .iter()
            .position(|line| {
                line.spans
                    .iter()
                    .any(|span| span.style.bg == Some(SELECTION))
            })
            .unwrap_or_default() as u16;
        let skip = (chosen + 1).saturating_sub(bar.height);
        let hits = &mut app.mouse.hits;
        hits.add(area, Target::Pane(Focus::Activity));
        let mut bindings = self.bindings.iter();
        for (i, line) in (0u16..).zip(&self.actions) {
            let mut x = bar.x;
            for spans in line.spans.chunks(CHIP_SPANS) {
                let width = spans.iter().map(Span::width).sum::<usize>() as u16;
                if spans.len() > 1
                    && let Some(binding) = bindings.next()
                    && i >= skip
                {
                    let chip = Rect::new(x, bar.y + i - skip, width, 1);
                    hits.add(chip.intersection(bar), Target::Action(binding.action));
                }
                x += width;
            }
        }
        frame.render_widget(Paragraph::new(self.actions).scroll((skip, 0)), bar);
        let rest = below(inner, info_rows + gap + action_rows + 1, inner.height);
        if self.mascot
            && let Some(art) =
                crate::brand::idle_mascot(rest.width, rest.height, app.clock.elapsed().as_millis())
        {
            frame.render_widget(Paragraph::new(art).fg(MUTED).centered(), rest);
        }
    }
}

fn below(area: Rect, offset: u16, height: u16) -> Rect {
    let offset = offset.min(area.height);
    Rect {
        y: area.y + offset,
        height: height.min(area.height - offset),
        ..area
    }
}

fn summary(app: &App) -> (String, Vec<Line<'static>>, Vec<Line<'static>>) {
    let catalog = app.catalog();
    let alias = catalog.alias.clone();
    let problem = |text: String| Line::from(text).fg(ATTENTION).bold();
    if catalog.unavailable {
        let heading = problem(format!("{alias} is unavailable"));
        let advice = "Check the workspace path or select a different workspace.";
        return (alias, Vec::new(), vec![heading, advice.into()]);
    }
    if let Some(pkg) = &app.pkg {
        let notice = app
            .selected_is_draft()
            .then(|| Line::from("Review and promote this draft before running it.").fg(ATTENTION));
        return (
            pkg.manifest.name.clone(),
            description(pkg.manifest.description.as_deref()),
            notice.into_iter().collect(),
        );
    }
    if let Ok(item) = catalog.selected() {
        return match &item.remote {
            Some(meta) => (
                meta.id.clone(),
                description(meta.description.as_deref()),
                Vec::new(),
            ),
            None => (
                item.name.clone(),
                Vec::new(),
                vec![problem("Could not load workflow".into())],
            ),
        };
    }
    let details = if let Some(reason) = catalog.offline() {
        vec![problem(format!("{alias} offline")), reason.into()]
    } else if catalog.is_remote() {
        vec![
            Line::from("Empty catalog").bold(),
            "Add a workflow to the daemon.".into(),
        ]
    } else {
        vec![
            Line::from(format!("No workflows in {alias}")).bold(),
            if app.multiple() {
                "Use a workflow from another workspace or create one. Choose where to save after reviewing the plan.".into()
            } else {
                "Describe what you want to automate. Review the plan before choosing where to save the workflow.".into()
            },
        ]
    };
    (alias, Vec::new(), details)
}

fn description(text: Option<&str>) -> Vec<Line<'static>> {
    let mut summary = String::new();
    for word in text.unwrap_or_default().split_whitespace() {
        if !summary.is_empty() {
            if summary.chars().count() + word.chars().count() >= SUMMARY_CHARS {
                summary.push('…');
                break;
            }
            summary.push(' ');
        }
        summary.push_str(word);
    }
    if summary.is_empty() {
        Vec::new()
    } else {
        vec![summary.into()]
    }
}

fn fields(app: &App) -> Vec<Vec<Span<'static>>> {
    let field = |label: &str, value: String| vec![format!("{label} ").fg(MUTED), value.into()];
    let catalog = app.catalog();
    let Some(pkg) = &app.pkg else {
        let location = catalog.location();
        let label = if catalog.is_remote() {
            "Daemon"
        } else {
            "Location"
        };
        return if location.is_empty() {
            Vec::new()
        } else {
            vec![field(label, location)]
        };
    };
    let mut fields = Vec::new();
    if !app.selected_is_draft() {
        fields.push(field("Run in", display_path(app.project_path())));
    }
    fields.push(field("Source", display_path(pkg.root.as_std_path())));
    let model = app.args.provider.as_ref();
    if let Some(alias) = model.or(pkg.manifest.providers.default.as_ref()) {
        fields.push(field("Model", alias.clone()));
    }
    fields
}

fn action_label(app: &App, binding: Binding) -> &'static str {
    match binding.action {
        Action::Run if app.inputs.has_fields() => "Prepare run",
        Action::Run => "Run",
        Action::Review => "Review",
        Action::Evolve if app.catalog().items.is_empty() => "Create or evolve",
        Action::Evolve => "Evolve",
        Action::EditFile => "Edit",
        Action::Inspector => "Models",
        Action::History => "History",
        Action::Workspaces => "Workspaces",
        Action::Commands => "Commands",
        _ => binding.label,
    }
}

fn chip(binding: Binding, label: &str, interactive: bool, active: bool) -> Vec<Span<'static>> {
    let key = binding.shortcut();
    if active {
        return vec![
            "› ".fg(ACCENT).bg(SELECTION).bold(),
            keycap(&key),
            format!(" {label} ").fg(ACCENT).bg(SELECTION).bold(),
        ];
    }
    if !interactive {
        return vec![format!("   {key}  {label} ").fg(MUTED)];
    }
    vec!["  ".into(), keycap(&key), format!(" {label} ").into()]
}

pub(in super::super) fn flow(
    items: impl IntoIterator<Item = Vec<Span<'static>>>,
    gap: &'static str,
    width: u16,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line> = Vec::new();
    let mut joinable = false;
    for item in items {
        let item = Line::from(item);
        let broken = item.width() > width.into();
        match lines.last_mut() {
            _ if broken => lines.extend(break_path(item, width)),
            Some(line) if joinable && line.width() + gap.len() + item.width() <= width.into() => {
                line.push_span(gap);
                line.spans.extend(item.spans);
            }
            _ => lines.push(item),
        }
        joinable = !broken;
    }
    lines
}

fn break_path(mut item: Line<'static>, width: u16) -> Vec<Line<'static>> {
    let Some(path) = item.spans.pop() else {
        return vec![item];
    };
    let mut lines = vec![item];
    for part in path.content.split_inclusive(['/', '\\']) {
        let part = Span::styled(part.to_owned(), path.style);
        match lines.last_mut() {
            Some(line) if line.width() + part.width() <= width.into() => line.push_span(part),
            _ => lines.push(part.into()),
        }
    }
    lines
}
