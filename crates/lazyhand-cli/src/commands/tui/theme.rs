use ratatui::prelude::*;
use ratatui::widgets::{Block, BorderType};

pub(super) const ACCENT: Color = Color::Rgb(97, 225, 187);
pub(super) const SUCCESS: Color = Color::Rgb(136, 208, 161);
pub(super) const ON_ACCENT: Color = Color::Black;
pub(super) const ATTENTION: Color = Color::Rgb(255, 193, 110);
pub(super) const ERROR: Color = Color::Rgb(255, 126, 137);
pub(super) const MUTED: Color = Color::Rgb(145, 158, 180);
pub(super) const BORDER: Color = Color::Rgb(78, 95, 119);
pub(super) const SELECTION: Color = Color::Rgb(30, 58, 63);
pub(super) const SPINNER: [char; 8] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧'];

pub(super) fn panel(title: impl Into<String>, color: Color) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(color)
        .title(
            format!(" {} ", title.into())
                .fg(if color == BORDER { MUTED } else { color })
                .bold(),
        )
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

pub(super) fn access_field(label: &str, text: String, narrow: bool) -> Line<'static> {
    let key = if narrow {
        format!(" {label}: ")
    } else {
        format!(" {label:<17} ")
    };
    Line::from(vec![key.fg(MUTED), text.into()])
}
