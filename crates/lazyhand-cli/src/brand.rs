use std::ffi::OsStr;
use std::io::IsTerminal;
use std::sync::OnceLock;

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span, Text};

const MASCOT_56: &str = include_str!("../../../assets/brand/ansi/mascot-56.ans");
const MASCOT_40: &str = include_str!("../../../assets/brand/ansi/mascot-40.ans");

const WIDE: (u16, u16) = (56, 22);
const COMPACT: (u16, u16) = (40, 16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mascot {
    Wide,
    Compact,
}

pub(crate) fn mascot_variant(width: u16, height: u16) -> Option<Mascot> {
    if width >= WIDE.0 && height >= WIDE.1 {
        Some(Mascot::Wide)
    } else if width >= COMPACT.0 && height >= COMPACT.1 {
        Some(Mascot::Compact)
    } else {
        None
    }
}

pub(crate) fn idle_mascot(width: u16, height: u16) -> Option<Text<'static>> {
    match mascot_variant(width, height)? {
        Mascot::Wide => Some(mascot_56_text().clone()),
        Mascot::Compact => Some(mascot_40_text().clone()),
    }
}

pub(crate) fn help_mascot(tty: bool, no_color: bool, width: Option<u16>) -> Option<&'static str> {
    if !tty || no_color {
        return None;
    }
    let width = width?;
    if width >= WIDE.0 {
        Some(MASCOT_56)
    } else if width >= COMPACT.0 {
        Some(MASCOT_40)
    } else {
        None
    }
}

pub(crate) fn help_requested<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut args = args.into_iter();
    let _ = args.next();
    for arg in args {
        let arg = arg.as_ref();
        if arg == "--" {
            return false;
        }
        if arg == "-h" || arg == "--help" || arg == "help" {
            return true;
        }
    }
    false
}

pub fn maybe_print_help_mascot() {
    if !help_requested(std::env::args_os()) {
        return;
    }
    let tty = std::io::stdout().is_terminal();
    let no_color = std::env::var_os("NO_COLOR").is_some();
    let width = crossterm::terminal::size().ok().map(|(cols, _)| cols);
    if let Some(art) = help_mascot(tty, no_color, width) {
        print!("{art}");
        if !art.ends_with('\n') {
            println!();
        }
        println!();
    }
}

pub(crate) fn parse_ansi(input: &str) -> Text<'static> {
    Text::from(input.lines().map(parse_line).collect::<Vec<_>>())
}

fn mascot_56_text() -> &'static Text<'static> {
    static TEXT: OnceLock<Text<'static>> = OnceLock::new();
    TEXT.get_or_init(|| parse_ansi(MASCOT_56))
}

fn mascot_40_text() -> &'static Text<'static> {
    static TEXT: OnceLock<Text<'static>> = OnceLock::new();
    TEXT.get_or_init(|| parse_ansi(MASCOT_40))
}

fn parse_line(line: &str) -> Line<'static> {
    let mut spans = Vec::new();
    let mut style = Style::reset();
    let mut buf = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            let mut params = String::new();
            let mut cmd = None;
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    cmd = Some(next);
                    break;
                }
                params.push(next);
            }
            if cmd == Some('m') {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), style));
                }
                apply_sgr(&mut style, &params);
            }
            continue;
        }
        buf.push(ch);
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, style));
    }
    Line::from(spans)
}

fn apply_sgr(style: &mut Style, params: &str) {
    if params.is_empty() {
        *style = Style::reset();
        return;
    }
    for part in params.split(';') {
        let Ok(code) = part.parse::<u16>() else {
            continue;
        };
        match code {
            0 => *style = Style::reset(),
            30..=37 => style.fg = Some(ansi_color(code - 30, false)),
            40..=47 => style.bg = Some(ansi_color(code - 40, false)),
            90..=97 => style.fg = Some(ansi_color(code - 90, true)),
            100..=107 => style.bg = Some(ansi_color(code - 100, true)),
            39 => style.fg = Some(Color::Reset),
            49 => style.bg = Some(Color::Reset),
            _ => {}
        }
    }
}

fn ansi_color(index: u16, bright: bool) -> Color {
    match (index, bright) {
        (0, false) => Color::Black,
        (1, false) => Color::Red,
        (2, false) => Color::Green,
        (3, false) => Color::Yellow,
        (4, false) => Color::Blue,
        (5, false) => Color::Magenta,
        (6, false) => Color::Cyan,
        (7, false) => Color::Gray,
        (0, true) => Color::DarkGray,
        (1, true) => Color::LightRed,
        (2, true) => Color::LightGreen,
        (3, true) => Color::LightYellow,
        (4, true) => Color::LightBlue,
        (5, true) => Color::LightMagenta,
        (6, true) => Color::LightCyan,
        (_, true) => Color::White,
        _ => Color::Reset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sgr_parser_applies_sixteen_color_codes_and_resets() {
        let text = parse_ansi("\u{1b}[0;97;40mHi\u{1b}[39;49m!\u{1b}[0m\n\u{1b}[90mX\u{1b}[m");
        assert_eq!(text.lines.len(), 2);
        assert_eq!(text.lines[0].spans[0].content, "Hi");
        assert_eq!(text.lines[0].spans[0].style.fg, Some(Color::White));
        assert_eq!(text.lines[0].spans[0].style.bg, Some(Color::Black));
        assert_eq!(text.lines[0].spans[1].content, "!");
        assert_eq!(text.lines[0].spans[1].style.fg, Some(Color::Reset));
        assert_eq!(text.lines[0].spans[1].style.bg, Some(Color::Reset));
        assert_eq!(text.lines[1].spans[0].content, "X");
        assert_eq!(text.lines[1].spans[0].style.fg, Some(Color::DarkGray));
    }

    #[test]
    fn embedded_mascots_keep_declared_dimensions() {
        let wide = parse_ansi(MASCOT_56);
        let compact = parse_ansi(MASCOT_40);
        assert_eq!(wide.lines.len(), 22);
        assert_eq!(compact.lines.len(), 16);
        assert!(wide.lines.iter().all(|line| line.width() == 56));
        assert!(compact.lines.iter().all(|line| line.width() == 40));
    }

    #[test]
    fn mascot_variant_picks_the_largest_fit() {
        assert_eq!(mascot_variant(56, 22), Some(Mascot::Wide));
        assert_eq!(mascot_variant(55, 22), Some(Mascot::Compact));
        assert_eq!(mascot_variant(56, 21), Some(Mascot::Compact));
        assert_eq!(mascot_variant(40, 16), Some(Mascot::Compact));
        assert_eq!(mascot_variant(39, 16), None);
        assert_eq!(mascot_variant(40, 15), None);
    }

    #[test]
    fn help_mascot_requires_a_tty_color_and_enough_columns() {
        assert_eq!(help_mascot(false, false, Some(80)), None);
        assert_eq!(help_mascot(true, true, Some(80)), None);
        assert_eq!(help_mascot(true, false, None), None);
        assert_eq!(help_mascot(true, false, Some(39)), None);
        assert_eq!(help_mascot(true, false, Some(40)), Some(MASCOT_40));
        assert_eq!(help_mascot(true, false, Some(56)), Some(MASCOT_56));
    }

    #[test]
    fn help_requested_detects_short_and_long_flags() {
        assert!(help_requested(["lazyhand", "--help"]));
        assert!(help_requested(["lazyhand", "-h"]));
        assert!(help_requested(["lazyhand", "help"]));
        assert!(help_requested(["lazyhand", "run", "--help"]));
        assert!(!help_requested(["lazyhand"]));
        assert!(!help_requested(["lazyhand", "run"]));
        assert!(!help_requested(["lazyhand", "--", "--help"]));
    }
}
