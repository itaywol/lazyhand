use lazyhand_policy::ProjectAccess;
use ratatui::prelude::*;
use ratatui::widgets::{Paragraph, Wrap};

use super::super::super::theme::*;
use super::Prompt;

impl Prompt {
    pub fn project_access(&self) -> Option<&ProjectAccess> {
        self.req.project_access.as_deref()
    }

    pub fn draw_access(&mut self, frame: &mut Frame, area: Rect) {
        let Some(access) = self.req.project_access.as_deref() else {
            return;
        };
        let width = area.width.min(108);
        let narrow = width < 76;
        let mut rows = vec![
            Line::from(vec![
                " Run ".bold(),
                access.workflow.clone().fg(ACCENT).bold(),
                " in this folder?".bold(),
            ]),
            access_field("Run in", access.target.display().to_string(), narrow),
            access_field("Source", access.source.display().to_string(), narrow),
        ];
        for warning in &access.warnings {
            rows.push(Line::from(format!(" ! {warning}")).fg(ATTENTION).bold());
        }
        if !access.details.is_empty() {
            rows.push(Line::default());
            for (label, text) in &access.details {
                rows.push(access_field(label, text.clone(), narrow));
            }
        }

        let choices = [
            ("Cancel", "Do not start the workflow."),
            ("Allow once", "Run now. Ask again next time."),
            (
                "Remember here",
                "Same workflow version, settings and folder only.",
            ),
        ];
        let decision: Vec<_> = choices
            .iter()
            .enumerate()
            .map(|(i, (name, hint))| {
                let label = if narrow {
                    name.to_string()
                } else {
                    format!("{name:<16} {hint}")
                };
                selected(label, self.choice == i)
            })
            .collect();
        let wrap = Wrap { trim: false };
        let text_height = Paragraph::new(rows.clone())
            .wrap(wrap)
            .line_count(width.saturating_sub(2));
        let height = area
            .height
            .min((text_height + 7).min(u16::MAX as usize) as u16);
        let card = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        let [body, actions] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(5)]).areas(card);
        self.scroll
            .draw(frame, body, panel("Project access", ATTENTION), rows, 0);
        let title = if narrow {
            [
                "Cancel · do not run",
                "Allow this run only",
                "Remember for this workflow and folder",
            ][self.choice]
        } else {
            "Choose an action"
        };
        frame.render_widget(
            Paragraph::new(decision).block(panel(title, ACCENT)),
            actions,
        );
    }
}
