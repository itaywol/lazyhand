#![cfg_attr(not(any(feature = "setup", feature = "init")), allow(dead_code))]

use std::path::{Path, PathBuf};

use clap::ValueEnum;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum ShellKind {
    Bash,
    Zsh,
    Fish,
    #[value(alias = "pwsh")]
    Powershell,
}

impl ShellKind {
    #[cfg(feature = "setup")]
    pub(crate) const ALL: [Self; 4] = [Self::Bash, Self::Zsh, Self::Fish, Self::Powershell];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
            Self::Powershell => "powershell",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "bash" => Some(Self::Bash),
            "zsh" => Some(Self::Zsh),
            "fish" => Some(Self::Fish),
            "pwsh" | "powershell" | "pwsh.exe" | "powershell.exe" => Some(Self::Powershell),
            _ => None,
        }
    }

    pub(crate) fn detect() -> Option<Self> {
        let shell = std::env::var("SHELL").ok()?;
        let name = Path::new(&shell).file_name()?.to_str()?;
        Self::from_name(name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditorKind {
    VsCode,
    Cursor,
    Windsurf,
    Zed,
    Neovim,
    Helix,
}

impl EditorKind {
    pub(crate) const ALL: [Self; 6] = [
        Self::VsCode,
        Self::Cursor,
        Self::Windsurf,
        Self::Zed,
        Self::Neovim,
        Self::Helix,
    ];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::VsCode => "vscode",
            Self::Cursor => "cursor",
            Self::Windsurf => "windsurf",
            Self::Zed => "zed",
            Self::Neovim => "neovim",
            Self::Helix => "helix",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::VsCode => "VS Code",
            Self::Cursor => "Cursor",
            Self::Windsurf => "Windsurf",
            Self::Zed => "Zed",
            Self::Neovim => "Neovim",
            Self::Helix => "Helix",
        }
    }

    pub(crate) fn configures_settings(self) -> bool {
        matches!(self, Self::VsCode | Self::Cursor | Self::Windsurf)
    }

    pub(crate) fn product_dir(self) -> Option<&'static str> {
        match self {
            Self::VsCode => Some("Code"),
            Self::Cursor => Some("Cursor"),
            Self::Windsurf => Some("Windsurf"),
            _ => None,
        }
    }

    fn programs(self) -> &'static [&'static str] {
        match self {
            Self::VsCode => &["code"],
            Self::Cursor => &["cursor"],
            Self::Windsurf => &["windsurf"],
            Self::Zed => &["zed"],
            Self::Neovim => &["nvim"],
            Self::Helix => &["hx", "helix"],
        }
    }

    fn bundle(self) -> Option<&'static str> {
        match self {
            Self::VsCode => Some("Visual Studio Code.app/Contents/Resources/app/bin/code"),
            Self::Cursor => Some("Cursor.app/Contents/Resources/app/bin/cursor"),
            Self::Windsurf => Some("Windsurf.app/Contents/Resources/app/bin/windsurf"),
            Self::Zed => Some("Zed.app/Contents/MacOS/zed"),
            Self::Neovim => Some("Neovim.app/Contents/MacOS/nvim"),
            Self::Helix => Some("Helix.app/Contents/MacOS/hx"),
        }
    }

    fn windows_rel(self) -> Option<&'static str> {
        match self {
            Self::VsCode => Some("Programs/Microsoft VS Code/bin/code.cmd"),
            Self::Cursor => Some("Programs/cursor/resources/app/bin/cursor.cmd"),
            Self::Windsurf => Some("Programs/Windsurf/bin/windsurf.cmd"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FoundEditor {
    pub(crate) kind: EditorKind,
    pub(crate) bin: PathBuf,
}

#[derive(Clone, Debug)]
pub(crate) struct Environment {
    pub(crate) shell: Option<ShellKind>,
    pub(crate) editors: Vec<FoundEditor>,
    pub(crate) lua_language_server: Option<PathBuf>,
}

pub(crate) fn detect() -> Environment {
    let editors = EditorKind::ALL
        .into_iter()
        .filter_map(|kind| {
            find_bin(kind.programs(), &editor_fallbacks(kind)).map(|bin| FoundEditor { kind, bin })
        })
        .collect();
    Environment {
        shell: ShellKind::detect(),
        editors,
        lua_language_server: find_bin(&["lua-language-server"], &lua_ls_fallbacks()),
    }
}

pub(crate) fn detection_line(env: &Environment) -> String {
    let shell = env.shell.map(ShellKind::as_str).unwrap_or("unknown");
    let editors = if env.editors.is_empty() {
        "none".to_string()
    } else {
        env.editors
            .iter()
            .map(|editor| editor.kind.label())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let lua = if env.lua_language_server.is_some() {
        "found"
    } else {
        "not found"
    };
    format!("Detected: shell {shell}; editors {editors}; lua-language-server {lua}")
}

fn find_bin(names: &[&str], extras: &[PathBuf]) -> Option<PathBuf> {
    for name in names {
        if let Ok(path) = which::which(name) {
            return Some(path);
        }
    }
    extras.iter().find(|path| path.is_file()).cloned()
}

fn editor_fallbacks(kind: EditorKind) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(rel) = kind.bundle() {
        paths.extend(app_bundles(rel));
    }
    if let Some(rel) = kind.windows_rel()
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
    {
        paths.push(PathBuf::from(local).join(rel));
    }
    paths
}

fn lua_ls_fallbacks() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from("/opt/homebrew/bin/lua-language-server"),
        PathBuf::from("/usr/local/bin/lua-language-server"),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        paths.push(PathBuf::from(local).join("lua-language-server/bin/lua-language-server.exe"));
    }
    paths
}

fn app_bundles(rel: &str) -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/Applications")];
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join("Applications"));
    }
    roots.into_iter().map(|root| root.join(rel)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_names_and_detection_line() {
        assert_eq!(ShellKind::from_name("zsh"), Some(ShellKind::Zsh));
        assert_eq!(
            ShellKind::from_name("pwsh.exe"),
            Some(ShellKind::Powershell)
        );
        assert_eq!(ShellKind::from_name("sh"), None);
        let line = detection_line(&Environment {
            shell: Some(ShellKind::Bash),
            editors: vec![FoundEditor {
                kind: EditorKind::Neovim,
                bin: PathBuf::from("nvim"),
            }],
            lua_language_server: None,
        });
        assert_eq!(
            line,
            "Detected: shell bash; editors Neovim; lua-language-server not found"
        );
    }
}
