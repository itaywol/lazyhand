use std::path::PathBuf;

use anyhow::{Context, Result};

pub(crate) mod completions;
pub(crate) mod detect;
pub(crate) mod editors;
pub(crate) mod jsonc;
pub(crate) mod schema;

#[cfg(feature = "setup")]
use detect::EditorKind;
#[cfg(feature = "init")]
use detect::Environment;
#[cfg(any(feature = "setup", feature = "init"))]
use detect::ShellKind;

pub(crate) struct Layout {
    pub(crate) home: PathBuf,
    #[cfg_attr(not(any(feature = "setup", feature = "init")), allow(dead_code))]
    pub(crate) config: PathBuf,
    pub(crate) lazyhand: PathBuf,
}

impl Layout {
    pub(crate) fn from_env() -> Result<Self> {
        let home = dirs::home_dir().context("could not locate the home directory")?;
        let config = dirs::config_dir().context("could not locate the user config directory")?;
        let lazyhand = lazyhand_secrets::user_config_dir()
            .context("could not locate the lazyhand config directory")?;
        Ok(Self {
            home,
            config,
            lazyhand,
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) lines: Vec<String>,
}

impl Report {
    pub(crate) fn line(&mut self, line: impl Into<String>) {
        self.lines.push(line.into());
    }

    #[cfg_attr(not(any(feature = "setup", feature = "init")), allow(dead_code))]
    pub(crate) fn extend(&mut self, lines: impl IntoIterator<Item = String>) {
        self.lines.extend(lines);
    }

    pub(crate) fn print(&self) {
        for line in &self.lines {
            println!("{line}");
        }
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(feature = "setup")]
pub(crate) fn status_report(layout: &Layout) -> Report {
    let env = detect::detect();
    let mut report = Report::default();
    let shell = env.shell.map(ShellKind::as_str).unwrap_or("unknown");
    report.line(format!("shell: {shell}"));
    report.extend(completions::status_lines(layout));
    report.line("editors:");
    for kind in EditorKind::ALL {
        match env.editors.iter().find(|editor| editor.kind == kind) {
            Some(found) => report.line(format!("  {}: found ({})", kind.id(), found.bin.display())),
            None => report.line(format!("  {}: missing", kind.id())),
        }
    }
    match &env.lua_language_server {
        Some(path) => report.line(format!("lua-language-server: found ({})", path.display())),
        None => report.line("lua-language-server: missing".to_string()),
    }
    report.line("schemas:");
    for name in [
        "manifest.schema.json",
        "lazyhand.toml.schema.json",
        "lazyhand.d.lua",
    ] {
        let state = if layout.lazyhand.join(name).is_file() {
            "present"
        } else {
            "missing"
        };
        report.line(format!("  {name}: {state}"));
    }
    report
}

#[cfg(feature = "init")]
pub(crate) fn offer_machine_setup() {
    let layout = match Layout::from_env() {
        Ok(layout) => layout,
        Err(err) => {
            eprintln!("Warning: optional setup skipped: {err:#}");
            return;
        }
    };
    let env = detect::detect();
    println!("{}", detect::detection_line(&env));
    match env.shell {
        Some(shell) => match confirm_no(&format!(
            "Install shell completions for {}?",
            shell.as_str()
        )) {
            Ok(true) => install_shell(&layout, shell),
            Ok(false) => {}
            Err(err) => eprintln!("Warning: skipped completion prompt: {err}"),
        },
        None => {
            println!("Shell could not be detected. Run `lazyhand completions <shell> --install`.");
        }
    }
    if env.editors.is_empty() {
        println!("No editors detected.");
        return;
    }
    let list = env
        .editors
        .iter()
        .map(|editor| editor.kind.label())
        .collect::<Vec<_>>()
        .join(", ");
    match confirm_no(&format!(
        "Set up detected editors ({list}) with extensions & schemas?"
    )) {
        Ok(true) => apply_editors(&layout, &env),
        Ok(false) => {}
        Err(err) => eprintln!("Warning: skipped editor prompt: {err}"),
    }
}

pub(crate) fn offer_workspace_vscode(dir: &std::path::Path, force: bool) {
    match confirm_no("Add `.vscode` workspace settings & extension recommendations?") {
        Ok(true) => {
            let layout = match Layout::from_env() {
                Ok(layout) => layout,
                Err(err) => {
                    eprintln!("Warning: .vscode settings were not written: {err:#}");
                    return;
                }
            };
            match editors::write_workspace(&layout, dir, force, false) {
                Ok(report) => report.print(),
                Err(err) => eprintln!("Warning: .vscode settings were not written: {err:#}"),
            }
        }
        Ok(false) => {}
        Err(err) => eprintln!("Warning: skipped .vscode prompt: {err}"),
    }
}

#[cfg(feature = "init")]
fn install_shell(layout: &Layout, shell: ShellKind) {
    let profile = (shell == ShellKind::Powershell).then(|| powershell_profile(layout));
    match completions::install(&completions::InstallRequest {
        shell,
        layout,
        dir: None,
        force: false,
        dry_run: false,
        profile,
    }) {
        Ok(report) => report.print(),
        Err(err) => eprintln!("Warning: shell completions were not installed: {err:#}"),
    }
}

#[cfg(feature = "init")]
fn apply_editors(layout: &Layout, env: &Environment) {
    match editors::apply_detected(layout, env, false, false) {
        Ok(report) => report.print(),
        Err(err) => eprintln!("Warning: editor setup did not finish: {err:#}"),
    }
}

pub(crate) fn powershell_profile(layout: &Layout) -> PathBuf {
    if let Some(profile) = std::env::var_os("PROFILE") {
        let profile = PathBuf::from(profile);
        if !profile.as_os_str().is_empty() {
            return profile;
        }
    }
    completions::default_powershell_profile(&layout.home)
}

fn confirm_no(prompt: &str) -> Result<bool> {
    #[cfg(any(feature = "init", feature = "setup"))]
    {
        cliclack::confirm(prompt)
            .initial_value(false)
            .interact()
            .map_err(Into::into)
    }
    #[cfg(not(any(feature = "init", feature = "setup")))]
    {
        let _ = prompt;
        Ok(false)
    }
}
