use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use crossterm::cursor::Show;
use crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::{Terminal, backend::CrosstermBackend};

use super::{App, Effect, keymap, ui};

struct Screen;

impl Screen {
    fn enter() -> io::Result<Self> {
        let screen = Self;
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore();
    }
}

fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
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
        terminal.draw(|frame| ui::draw(frame, &mut app))?;
        if (app.live.is_some() || app.loading.is_some()) && !event::poll(Duration::from_millis(80))?
        {
            continue;
        }
        let result = match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let Some(action) = keymap::resolve(&app, key) else {
                    continue;
                };
                app.dispatch(action)
            }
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
                if let Err(e) = app.reload().and(result) {
                    app.notice = e.to_string();
                }
            }
            Ok(Effect::None) => {}
            Err(e) => app.notice = format!("{e:#}"),
        }
    }
}

fn edit(path: &Path) -> Result<()> {
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.trim().is_empty())
        .context("Set $VISUAL or $EDITOR to edit harness files")?;
    let mut parts = editor.split_whitespace();
    let mut command = if Path::new(&editor).is_file() {
        Command::new(&editor)
    } else {
        let mut cmd = Command::new(parts.next().context("empty editor")?);
        cmd.args(parts);
        cmd
    };
    let status = command
        .arg(path)
        .status()
        .with_context(|| format!("cannot start {editor}"))?;
    ensure!(status.success(), "editor exited with {status}");
    Ok(())
}
