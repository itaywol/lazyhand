use std::io::{self, IsTerminal};
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, ensure};
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyEventKind, KeyboardEnhancementFlags, MouseEventKind, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::{Terminal, backend::CrosstermBackend};

use super::{App, Effect, keymap, mouse, ui};

struct Screen {
    mouse: bool,
}

impl Screen {
    fn enter() -> io::Result<Self> {
        let screen = Self { mouse: false };
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        let _ = execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
        Ok(screen)
    }

    fn capture(&mut self, on: bool) -> io::Result<()> {
        if self.mouse == on {
            return Ok(());
        }
        self.mouse = on;
        if on {
            execute!(io::stdout(), EnableMouseCapture)
        } else {
            execute!(io::stdout(), DisableMouseCapture)
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore();
    }
}

fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), DisableMouseCapture);
    let _ = execute!(
        io::stdout(),
        PopKeyboardEnhancementFlags,
        DisableBracketedPaste,
        Show,
        LeaveAlternateScreen
    );
}

pub(super) fn run(mut app: App) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "lazyhand tui requires an interactive terminal"
    );
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
    let mut screen = Screen::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    loop {
        app.tick();
        screen.capture(app.mouse.on)?;
        terminal.draw(|frame| ui::draw(frame, &mut app))?;
        let timeout = if app.live.is_some() || app.loading.is_some() {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(crate::brand::FRAME_MS as u64)
        };
        if !event::poll(timeout)? {
            continue;
        }
        let mut next = event::read()?;
        while matches!(next, Event::Mouse(mouse) if mouse.kind == MouseEventKind::Moved)
            && event::poll(Duration::ZERO)?
        {
            next = event::read()?;
        }
        let result = match next {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let Some(action) = keymap::resolve(&app, key) else {
                    continue;
                };
                app.dispatch(action)
            }
            Event::Mouse(event) => mouse::handle(&mut app, event),
            Event::Paste(text) => {
                app.paste(&text);
                continue;
            }
            _ => continue,
        };
        match result {
            Ok(Effect::Quit) => return Ok(()),
            Ok(Effect::Edit(path)) => {
                drop(screen);
                let result = edit(&path);
                screen = Screen::enter()?;
                terminal.clear()?;
                let reopen = app.reopen_review;
                if let Err(e) = app.reload().and(result) {
                    app.report_error(e.to_string());
                }
                if reopen {
                    app.reopen_review = false;
                    app.reopen_draft_review();
                }
            }
            Ok(Effect::EditText { initial, suffix }) => {
                drop(screen);
                let result = super::external_editor::edit_text(&initial, suffix);
                screen = Screen::enter()?;
                terminal.clear()?;
                app.finish_text_edit(result);
            }
            Ok(Effect::None) => {}
            Err(e) => app.report_error(format!("{e:#}")),
        }
    }
}

fn edit(path: &Path) -> Result<()> {
    super::external_editor::edit_path(path)
}
