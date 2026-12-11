use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepAction {
    Continue,
    Quit,
}

/// Interactive step controller for `lazyhand run --step`.
pub struct StepController {
    enabled: AtomicBool,
    step_lines: bool,
    quit_requested: AtomicBool,
}

impl StepController {
    pub fn new(step_lines: bool) -> Self {
        Self {
            enabled: AtomicBool::new(true),
            step_lines,
            quit_requested: AtomicBool::new(false),
        }
    }

    pub fn step_lines(&self) -> bool {
        self.step_lines
    }

    pub fn is_quit(&self) -> bool {
        self.quit_requested.load(Ordering::SeqCst)
    }

    pub fn pause(&self, label: &str, detail: &str) -> StepAction {
        if self.quit_requested.load(Ordering::SeqCst) {
            return StepAction::Quit;
        }
        if !self.enabled.load(Ordering::SeqCst) {
            return StepAction::Continue;
        }

        eprintln!("\n[step] {label}");
        if !detail.is_empty() {
            eprintln!("  {detail}");
        }
        eprint!("[step] (n)ext / (c)ontinue / (q)uit > ");
        let _ = io::stderr().flush();

        let mut line = String::new();
        let stdin = io::stdin();
        let read = stdin.lock().read_line(&mut line);
        match read {
            Ok(0) | Err(_) => {
                // Non-interactive stdin: continue
                self.enabled.store(false, Ordering::SeqCst);
                StepAction::Continue
            }
            Ok(_) => match line.trim().to_ascii_lowercase().as_str() {
                "c" | "continue" => {
                    self.enabled.store(false, Ordering::SeqCst);
                    StepAction::Continue
                }
                "q" | "quit" => {
                    self.quit_requested.store(true, Ordering::SeqCst);
                    StepAction::Quit
                }
                _ => StepAction::Continue,
            },
        }
    }
}
