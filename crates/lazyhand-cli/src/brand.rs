use std::ffi::OsStr;
use std::io::IsTerminal;

#[cfg(feature = "tui")]
use ratatui::text::{Line, Text};
#[cfg(feature = "tui")]
use std::sync::OnceLock;

const FRAMES: [&str; 4] = [
    include_str!("../../../assets/brand/ascii/frame1.txt"),
    include_str!("../../../assets/brand/ascii/frame2.txt"),
    include_str!("../../../assets/brand/ascii/frame3.txt"),
    include_str!("../../../assets/brand/ascii/frame4.txt"),
];

pub(crate) const WIDTH: u16 = 40;
#[cfg(feature = "tui")]
pub(crate) const HEIGHT: u16 = 17;
#[cfg(feature = "tui")]
pub(crate) const FRAME_MS: u128 = 330;

#[cfg(feature = "tui")]
pub(crate) fn frame_index(elapsed_ms: u128) -> usize {
    ((elapsed_ms / FRAME_MS) as usize) % FRAMES.len()
}

#[cfg(feature = "tui")]
pub(crate) fn idle_mascot(width: u16, height: u16, elapsed_ms: u128) -> Option<Text<'static>> {
    if width >= WIDTH && height >= HEIGHT {
        Some(frame_text(frame_index(elapsed_ms)).clone())
    } else {
        None
    }
}

pub(crate) fn help_mascot(tty: bool, width: Option<u16>) -> Option<&'static str> {
    if !tty {
        return None;
    }
    let width = width?;
    (width >= WIDTH).then_some(FRAMES[0])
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
    if let Some(art) = help_mascot(tty, terminal_columns()) {
        print!("{art}");
        if !art.ends_with('\n') {
            println!();
        }
        println!();
    }
}

#[cfg(feature = "tui")]
fn terminal_columns() -> Option<u16> {
    crossterm::terminal::size().ok().map(|(cols, _)| cols)
}

#[cfg(not(feature = "tui"))]
fn terminal_columns() -> Option<u16> {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse().ok())
}

#[cfg(feature = "tui")]
fn parse_plain(art: &'static str) -> Text<'static> {
    Text::from(art.lines().map(Line::from).collect::<Vec<_>>())
}

#[cfg(feature = "tui")]
fn frame_text(index: usize) -> &'static Text<'static> {
    static TEXT: [OnceLock<Text<'static>>; 4] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    TEXT[index].get_or_init(|| parse_plain(FRAMES[index]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "tui")]
    fn assert_frame_dimensions(art: &'static str) {
        let lines: Vec<_> = art.lines().collect();
        assert_eq!(lines.len(), usize::from(HEIGHT));
        assert!(
            lines
                .iter()
                .all(|line| line.chars().count() == usize::from(WIDTH))
        );
        assert!(!art.contains('\u{1b}'));
        let text = parse_plain(art);
        assert_eq!(text.lines.len(), usize::from(HEIGHT));
        assert!(
            text.lines
                .iter()
                .all(|line| line.width() == usize::from(WIDTH))
        );
    }

    #[cfg(feature = "tui")]
    #[test]
    fn frames_keep_declared_dimensions() {
        for frame in FRAMES {
            assert_frame_dimensions(frame);
        }
    }

    #[cfg(feature = "tui")]
    #[test]
    fn frame_index_advances_and_wraps() {
        assert_eq!(frame_index(0), 0);
        assert_eq!(frame_index(FRAME_MS - 1), 0);
        assert_eq!(frame_index(FRAME_MS), 1);
        assert_eq!(frame_index(FRAME_MS * 2), 2);
        assert_eq!(frame_index(FRAME_MS * 3), 3);
        assert_eq!(frame_index(FRAME_MS * 4), 0);
        assert_eq!(frame_index(FRAME_MS * 5), 1);
    }

    #[cfg(feature = "tui")]
    #[test]
    fn idle_mascot_requires_a_40_by_17_pane() {
        assert!(idle_mascot(WIDTH, HEIGHT, 0).is_some());
        assert_eq!(
            idle_mascot(WIDTH, HEIGHT, 0).unwrap().lines.len(),
            usize::from(HEIGHT)
        );
        assert!(idle_mascot(WIDTH - 1, HEIGHT, 0).is_none());
        assert!(idle_mascot(WIDTH, HEIGHT - 1, 0).is_none());
        assert_eq!(
            idle_mascot(WIDTH, HEIGHT, FRAME_MS).unwrap().lines[1]
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            FRAMES[1].lines().nth(1).unwrap()
        );
    }

    #[test]
    fn help_mascot_requires_a_tty_and_enough_columns() {
        assert_eq!(help_mascot(false, Some(80)), None);
        assert_eq!(help_mascot(true, None), None);
        assert_eq!(help_mascot(true, Some(WIDTH - 1)), None);
        assert_eq!(help_mascot(true, Some(WIDTH)), Some(FRAMES[0]));
        assert_eq!(help_mascot(true, Some(80)), Some(FRAMES[0]));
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
