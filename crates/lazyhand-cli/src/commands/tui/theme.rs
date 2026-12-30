use ratatui::prelude::*;
use ratatui::widgets::{Block, BorderType};

pub(super) const ACCENT: Color = Color::Rgb(97, 225, 187);
pub(super) const SUCCESS: Color = Color::Rgb(136, 208, 161);
pub(super) const ON_ACCENT: Color = Color::Rgb(16, 22, 30);
pub(super) const ATTENTION: Color = Color::Rgb(255, 193, 110);
pub(super) const ERROR: Color = Color::Rgb(255, 126, 137);
pub(super) const MUTED: Color = Color::Rgb(145, 158, 180);
pub(super) const BORDER: Color = Color::Rgb(78, 95, 119);
pub(super) const SELECTION: Color = Color::Rgb(30, 58, 63);
pub(super) const SURFACE: Color = Color::Rgb(32, 40, 54);
pub(super) const ON_SURFACE: Color = Color::Rgb(222, 230, 241);
pub(super) const KEYCAP: Color = Color::Rgb(54, 67, 89);
pub(super) const SPINNER: [char; 8] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧'];

pub(super) fn panel(title: impl Into<String>, focused: bool) -> Block<'static> {
    if focused {
        modal(title, ACCENT)
    } else {
        framed(title.into().fg(MUTED), BORDER)
    }
}

pub(super) fn modal(title: impl Into<String>, color: Color) -> Block<'static> {
    framed(title.into().fg(color).bold(), color)
}

fn framed(title: Span<'static>, border: Color) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(border)
        .title(Span::styled(format!(" {} ", title.content), title.style))
}

pub(super) fn pill(text: &str, color: Color) -> Span<'static> {
    format!(" {text} ").fg(ON_ACCENT).bg(color).bold()
}

pub(super) fn keycap(key: &str) -> Span<'static> {
    format!(" {key} ").fg(ACCENT).bg(KEYCAP).bold()
}

pub(super) fn selected(text: String, active: bool) -> Line<'static> {
    if active {
        Line::from(format!(" › {text}"))
            .fg(ACCENT)
            .bg(SELECTION)
            .bold()
    } else {
        Line::from(format!("   {text}"))
    }
}

pub(super) fn fill_selected(buffer: &mut Buffer, area: Rect) {
    let area = area.intersection(buffer.area);
    if area.is_empty() {
        return;
    }
    for row in area.rows() {
        if buffer[(row.x, row.y)].bg == SELECTION {
            buffer.set_style(row, Style::new().bg(SELECTION));
        }
    }
}

pub(super) fn access_field(label: &str, text: String, narrow: bool) -> Line<'static> {
    let key = if narrow {
        format!(" {label}: ")
    } else {
        format!(" {label:<17} ")
    };
    Line::from(vec![key.fg(MUTED), text.into()])
}
