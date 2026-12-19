use std::ffi::OsStr;
use std::io::IsTerminal;
use std::sync::OnceLock;

use ratatui::text::{Line, Text};

const MASCOT: &str = include_str!("../../../assets/brand/ansi/mascot-man.txt");
const MASCOT_COMPACT: &str = include_str!("../../../assets/brand/ansi/mascot-man-compact.txt");

const FULL: (u16, u16) = (100, 55);
const COMPACT: (u16, u16) = (40, 16);

pub(crate) fn idle_mascot(width: u16, height: u16) -> Option<Text<'static>> {
    if width >= FULL.0 && height >= FULL.1 {
        Some(full_text().clone())
    } else if width >= COMPACT.0 && height >= COMPACT.1 {
        Some(compact_text().clone())
    } else {
        None
    }
}

pub(crate) fn help_mascot(tty: bool, width: Option<u16>) -> Option<&'static str> {
    if !tty {
        return None;
    }
    let width = width?;
    if width >= FULL.0 {
        Some(MASCOT)
    } else if width >= COMPACT.0 {
        Some(MASCOT_COMPACT)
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
    let width = crossterm::terminal::size().ok().map(|(cols, _)| cols);
    if let Some(art) = help_mascot(tty, width) {
        print!("{art}");
        if !art.ends_with('\n') {
            println!();
        }
        println!();
    }
}

fn parse_plain(art: &'static str) -> Text<'static> {
    Text::from(art.lines().map(Line::from).collect::<Vec<_>>())
}

fn full_text() -> &'static Text<'static> {
    static TEXT: OnceLock<Text<'static>> = OnceLock::new();
    TEXT.get_or_init(|| parse_plain(MASCOT))
}

fn compact_text() -> &'static Text<'static> {
    static TEXT: OnceLock<Text<'static>> = OnceLock::new();
    TEXT.get_or_init(|| parse_plain(MASCOT_COMPACT))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_plain_dimensions(art: &'static str, width: u16, height: u16) {
        let lines: Vec<_> = art.lines().collect();
        assert_eq!(lines.len(), usize::from(height));
        assert!(lines.iter().all(|line| line.len() == usize::from(width)));
        assert!(art.is_ascii());
        assert!(!art.contains('\u{1b}'));
        let text = parse_plain(art);
        assert_eq!(text.lines.len(), usize::from(height));
        assert!(
            text.lines
                .iter()
                .all(|line| line.width() == usize::from(width))
        );
    }

    #[test]
    fn asset_mascots_keep_declared_dimensions() {
        assert_plain_dimensions(MASCOT, FULL.0, FULL.1);
        assert_plain_dimensions(MASCOT_COMPACT, COMPACT.0, COMPACT.1);
    }

    #[test]
    fn idle_mascot_picks_the_largest_fit() {
        assert!(idle_mascot(FULL.0, FULL.1).is_some());
        assert_eq!(
            idle_mascot(FULL.0, FULL.1).unwrap().lines.len(),
            usize::from(FULL.1)
        );
        assert_eq!(
            idle_mascot(FULL.0 - 1, FULL.1).unwrap().lines.len(),
            usize::from(COMPACT.1)
        );
        assert_eq!(
            idle_mascot(COMPACT.0, COMPACT.1).unwrap().lines.len(),
            usize::from(COMPACT.1)
        );
        assert!(idle_mascot(COMPACT.0 - 1, COMPACT.1).is_none());
        assert!(idle_mascot(COMPACT.0, COMPACT.1 - 1).is_none());
    }

    #[test]
    fn help_mascot_requires_a_tty_and_enough_columns() {
        assert_eq!(help_mascot(false, Some(120)), None);
        assert_eq!(help_mascot(true, None), None);
        assert_eq!(help_mascot(true, Some(COMPACT.0 - 1)), None);
        assert_eq!(help_mascot(true, Some(COMPACT.0)), Some(MASCOT_COMPACT));
        assert_eq!(help_mascot(true, Some(80)), Some(MASCOT_COMPACT));
        assert_eq!(help_mascot(true, Some(FULL.0)), Some(MASCOT));
        assert_eq!(help_mascot(true, Some(120)), Some(MASCOT));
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
