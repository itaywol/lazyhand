use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::CommandFactory;
use serde::{Deserialize, Serialize};

use super::detect::ShellKind;
use super::{Layout, Report, sha256_hex};

const PROFILE_BEGIN: &str = "# >>> lazyhand completions >>>";
const PROFILE_END: &str = "# <<< lazyhand completions <<<";

pub(crate) struct InstallRequest<'a> {
    pub(crate) shell: ShellKind,
    pub(crate) layout: &'a Layout,
    pub(crate) dir: Option<&'a Path>,
    pub(crate) force: bool,
    pub(crate) dry_run: bool,
    pub(crate) profile: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CompletionReceipt {
    #[serde(default)]
    shells: BTreeMap<String, CompletionRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CompletionRecord {
    path: String,
    sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_path: Option<String>,
    #[serde(default)]
    profile_created: bool,
}

pub(crate) fn completion_script(shell: ShellKind) -> Result<String> {
    // clap_complete's shell generators emit hidden subcommands and flags.
    // Build a command that only contains what this binary actually includes.
    let mut cmd = completion_command(&crate::Cli::command());
    let mut buf = Vec::new();
    match shell {
        ShellKind::Bash => {
            clap_complete::generate(clap_complete::shells::Bash, &mut cmd, "lazyhand", &mut buf)
        }
        ShellKind::Zsh => {
            clap_complete::generate(clap_complete::shells::Zsh, &mut cmd, "lazyhand", &mut buf)
        }
        ShellKind::Fish => {
            clap_complete::generate(clap_complete::shells::Fish, &mut cmd, "lazyhand", &mut buf)
        }
        ShellKind::Powershell => clap_complete::generate(
            clap_complete::shells::PowerShell,
            &mut cmd,
            "lazyhand",
            &mut buf,
        ),
    }
    let mut script = String::from_utf8(buf).context("completion script was not utf-8")?;
    if !script.ends_with('\n') {
        script.push('\n');
    }
    Ok(script)
}

fn completion_command(cmd: &clap::Command) -> clap::Command {
    // This clap build only accepts `'static` command names.
    let mut built = clap::Command::new(static_label(cmd.get_name()));
    if let Some(version) = cmd.get_version() {
        built = built.version(static_label(version));
    }
    if let Some(long_version) = cmd.get_long_version() {
        built = built.long_version(static_label(long_version));
    }
    if let Some(about) = cmd.get_about() {
        built = built.about(about.clone());
    }
    if let Some(long_about) = cmd.get_long_about() {
        built = built.long_about(long_about.clone());
    }
    for alias in cmd.get_visible_aliases() {
        built = built.visible_alias(static_label(alias));
    }
    if cmd.is_disable_help_subcommand_set() {
        built = built.disable_help_subcommand(true);
    }
    for arg in cmd.get_arguments() {
        if arg.is_hide_set() {
            continue;
        }
        built = built.arg(arg.clone());
    }
    for sub in cmd.get_subcommands() {
        if sub.is_hide_set() {
            continue;
        }
        built = built.subcommand(completion_command(sub));
    }
    built
}

fn static_label(label: &str) -> &'static str {
    Box::leak(label.to_owned().into_boxed_str())
}

pub(crate) fn install(request: &InstallRequest<'_>) -> Result<Report> {
    let script = completion_script(request.shell)?;
    let path = completion_path(request);
    let hash = sha256_hex(script.as_bytes());
    let mut report = Report::default();
    if path.is_file() {
        let existing =
            std::fs::read(&path).with_context(|| format!("failed to read {}", path.display()))?;
        if sha256_hex(&existing) != hash && !request.force {
            if request.dry_run {
                report.line(format!(
                    "would keep modified completion file {} (pass --force to overwrite)",
                    path.display()
                ));
                return Ok(report);
            }
            bail!(
                "refusing to overwrite modified completion file `{}` (re-run with --force)",
                path.display()
            );
        }
    }
    let profile = request.shell == ShellKind::Powershell;
    let profile_path = if profile {
        Some(
            request
                .profile
                .clone()
                .unwrap_or_else(|| default_powershell_profile(&request.layout.home)),
        )
    } else {
        None
    };
    if request.dry_run {
        report.line(format!("would write {}", path.display()));
        if let Some(profile_path) = &profile_path {
            report.line(format!(
                "would update PowerShell profile {}",
                profile_path.display()
            ));
        }
        report.line(format!(
            "would record receipt {}",
            receipt_path(request.layout).display()
        ));
    } else {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        write_file(&path, script.as_bytes())?;
        let mut profile_created = false;
        if let Some(profile_path) = &profile_path {
            profile_created = write_profile_block(profile_path, &path)?;
            report.line(format!(
                "updated PowerShell profile {}",
                profile_path.display()
            ));
        }
        save_record(
            request.layout,
            request.shell,
            CompletionRecord {
                path: path.display().to_string(),
                sha256: hash,
                profile_path: profile_path.map(|path| path.display().to_string()),
                profile_created,
            },
        )?;
        report.line(format!(
            "installed {} completions to {}",
            request.shell.as_str(),
            path.display()
        ));
    }
    if request.shell == ShellKind::Zsh
        && let Some(hint) = zsh_fpath_hint(&request.layout.home, &path)
    {
        report.line(hint);
    }
    Ok(report)
}

pub(crate) fn uninstall(
    layout: &Layout,
    shell: Option<ShellKind>,
    force: bool,
    dry_run: bool,
) -> Result<Report> {
    let path = receipt_path(layout);
    let mut receipt = load_receipt(&path)?;
    if receipt.shells.is_empty() {
        let mut report = Report::default();
        report.line("no completion receipt; nothing to remove");
        return Ok(report);
    }
    let shells: Vec<String> = match shell {
        Some(shell) => vec![shell.as_str().to_string()],
        None => receipt.shells.keys().cloned().collect(),
    };
    let mut report = Report::default();
    for name in shells {
        let Some(record) = receipt.shells.get(&name).cloned() else {
            report.line(format!("no completion receipt for {name}"));
            continue;
        };
        let file = PathBuf::from(&record.path);
        if file.is_file() {
            let current = std::fs::read(&file)
                .with_context(|| format!("failed to read {}", file.display()))?;
            if sha256_hex(&current) != record.sha256 && !force {
                if dry_run {
                    report.line(format!(
                        "would keep modified completion file {} (pass --force to remove)",
                        file.display()
                    ));
                } else {
                    bail!(
                        "refusing to remove modified completion file `{}` (re-run with --force)",
                        file.display()
                    );
                }
                continue;
            }
        }
        if dry_run {
            report.line(format!("would remove {}", file.display()));
            if record.profile_path.is_some() {
                report.line("would remove the PowerShell profile block".to_string());
            }
            continue;
        }
        if file.is_file() {
            std::fs::remove_file(&file)
                .with_context(|| format!("failed to remove {}", file.display()))?;
            report.line(format!("removed {}", file.display()));
        } else {
            report.line(format!(
                "completion file {} is already gone",
                file.display()
            ));
        }
        if let Some(profile) = record.profile_path.as_deref() {
            remove_profile_block(Path::new(profile), record.profile_created, &mut report)?;
        }
        receipt.shells.remove(&name);
    }
    if !dry_run {
        write_receipt(&path, &receipt)?;
    }
    Ok(report)
}

#[cfg(feature = "setup")]
pub(crate) fn status_lines(layout: &Layout) -> Vec<String> {
    let receipt = load_receipt(&receipt_path(layout)).unwrap_or_default();
    let mut lines = vec!["completions:".to_string()];
    for shell in ShellKind::ALL {
        let state = match receipt.shells.get(shell.as_str()) {
            Some(record) => {
                let file = PathBuf::from(&record.path);
                if !file.is_file() {
                    "missing"
                } else if std::fs::read(&file)
                    .ok()
                    .is_some_and(|bytes| sha256_hex(&bytes) == record.sha256)
                {
                    "installed"
                } else {
                    "modified"
                }
            }
            None if default_completion_path(shell, layout).is_file() => "present",
            None => "not installed",
        };
        lines.push(format!("  {}: {state}", shell.as_str()));
    }
    lines
}

pub(crate) fn default_powershell_profile(home: &Path) -> PathBuf {
    if cfg!(windows) {
        home.join("Documents/PowerShell/Microsoft.PowerShell_profile.ps1")
    } else {
        home.join(".config/powershell/Microsoft.PowerShell_profile.ps1")
    }
}

fn completion_path(request: &InstallRequest<'_>) -> PathBuf {
    match request.dir {
        Some(dir) => dir.join(file_name(request.shell)),
        None => default_completion_path(request.shell, request.layout),
    }
}

fn default_completion_path(shell: ShellKind, layout: &Layout) -> PathBuf {
    match shell {
        ShellKind::Bash => layout
            .home
            .join(".local/share/bash-completion/completions/lazyhand"),
        ShellKind::Zsh => layout.home.join(".zsh/completions/_lazyhand"),
        ShellKind::Fish => layout.home.join(".config/fish/completions/lazyhand.fish"),
        ShellKind::Powershell => layout.lazyhand.join("lazyhand.ps1"),
    }
}

fn file_name(shell: ShellKind) -> &'static str {
    match shell {
        ShellKind::Bash => "lazyhand",
        ShellKind::Zsh => "_lazyhand",
        ShellKind::Fish => "lazyhand.fish",
        ShellKind::Powershell => "lazyhand.ps1",
    }
}

fn receipt_path(layout: &Layout) -> PathBuf {
    layout.lazyhand.join("completions-receipt.json")
}

fn zsh_fpath_hint(home: &Path, completion_file: &Path) -> Option<String> {
    let dir = completion_file.parent()?;
    for name in [".zshrc", ".zshenv"] {
        if let Ok(text) = std::fs::read_to_string(home.join(name))
            && fpath_references(&text, dir)
        {
            return None;
        }
    }
    let zshrc = home.join(".zshrc");
    Some(format!(
        "Add this to {}:\n\nfpath=({} $fpath)\nautoload -Uz compinit && compinit",
        zshrc.display(),
        dir.display()
    ))
}

fn fpath_references(text: &str, dir: &Path) -> bool {
    let rendered = dir.display().to_string();
    if text.contains(&rendered) {
        return true;
    }
    let lossy = dir.to_string_lossy().replace('\\', "/");
    lossy.ends_with(".zsh/completions") && text.contains(".zsh/completions")
}

fn write_profile_block(profile: &Path, script: &Path) -> Result<bool> {
    let created = !profile.exists();
    let existing = if created {
        String::new()
    } else {
        std::fs::read_to_string(profile)
            .with_context(|| format!("failed to read {}", profile.display()))?
    };
    let updated = upsert_block(&existing, &profile_block(script));
    if let Some(parent) = profile.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_file(profile, updated.as_bytes())?;
    Ok(created)
}

fn remove_profile_block(profile: &Path, created: bool, report: &mut Report) -> Result<()> {
    if !profile.is_file() {
        report.line(format!(
            "PowerShell profile {} is already gone",
            profile.display()
        ));
        return Ok(());
    }
    let existing = std::fs::read_to_string(profile)
        .with_context(|| format!("failed to read {}", profile.display()))?;
    let (stripped, found) = strip_block(&existing);
    if !found {
        report.line(format!(
            "PowerShell profile {} has no lazyhand block",
            profile.display()
        ));
        return Ok(());
    }
    if created && stripped.trim().is_empty() {
        std::fs::remove_file(profile)
            .with_context(|| format!("failed to remove {}", profile.display()))?;
        report.line(format!("removed {}", profile.display()));
    } else {
        write_file(profile, stripped.as_bytes())?;
        report.line(format!("removed lazyhand block from {}", profile.display()));
    }
    Ok(())
}

fn profile_block(script: &Path) -> String {
    let quoted = script.display().to_string().replace('\'', "''");
    format!("{PROFILE_BEGIN}\n. '{quoted}'\n{PROFILE_END}\n")
}

fn upsert_block(text: &str, block: &str) -> String {
    let (stripped, _) = strip_block(text);
    let mut out = stripped;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(block);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn strip_block(text: &str) -> (String, bool) {
    let Some(start) = text.find(PROFILE_BEGIN) else {
        return (text.to_string(), false);
    };
    let Some(end_rel) = text[start..].find(PROFILE_END) else {
        return (text.to_string(), false);
    };
    let end = start + end_rel + PROFILE_END.len();
    let mut rest = &text[end..];
    if let Some(stripped) = rest.strip_prefix('\n') {
        rest = stripped;
    }
    let mut head = text[..start].to_string();
    if head.ends_with("\n\n") {
        head.pop();
    }
    head.push_str(rest);
    (head, true)
}

fn load_receipt(path: &Path) -> Result<CompletionReceipt> {
    if !path.is_file() {
        return Ok(CompletionReceipt::default());
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("invalid completion receipt {}", path.display()))
}

fn save_record(layout: &Layout, shell: ShellKind, record: CompletionRecord) -> Result<()> {
    let path = receipt_path(layout);
    let mut receipt = load_receipt(&path)?;
    receipt.shells.insert(shell.as_str().to_string(), record);
    write_receipt(&path, &receipt)
}

fn write_receipt(path: &Path, receipt: &CompletionReceipt) -> Result<()> {
    if receipt.shells.is_empty() {
        if path.is_file() {
            std::fs::remove_file(path)?;
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(receipt)? + "\n";
    write_file(path, text.as_bytes())
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = std::fs::File::create(path)
        .with_context(|| format!("failed to write {}", path.display()))?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(root: &Path) -> Layout {
        Layout {
            home: root.join("home"),
            config: root.join("xdg"),
            lazyhand: root.join("xdg/lazyhand"),
        }
    }

    #[test]
    fn scripts_follow_visible_subcommands() {
        use clap::CommandFactory;

        let source = crate::Cli::command();
        let visible = completion_command(&source);
        let names: std::collections::BTreeSet<_> = visible
            .get_subcommands()
            .map(|sub| sub.get_name().to_string())
            .collect();
        for sub in source.get_subcommands() {
            assert_eq!(
                names.contains(sub.get_name()),
                !sub.is_hide_set(),
                "completion command for `{}` (hidden={})",
                sub.get_name(),
                sub.is_hide_set()
            );
        }
        assert_eq!(command_has_long(&visible, "tui"), cfg!(feature = "tui"));
        assert_no_hidden(&visible);
    }

    fn assert_no_hidden(cmd: &clap::Command) {
        assert!(
            cmd.get_arguments().all(|arg| !arg.is_hide_set()),
            "completion command kept a hidden flag on `{}`",
            cmd.get_name()
        );
        for sub in cmd.get_subcommands() {
            assert!(
                !sub.is_hide_set(),
                "completion command kept hidden subcommand `{}`",
                sub.get_name()
            );
            assert_no_hidden(sub);
        }
    }

    fn command_has_long(cmd: &clap::Command, long: &str) -> bool {
        cmd.get_arguments().any(|arg| arg.get_long() == Some(long))
            || cmd.get_subcommands().any(|sub| command_has_long(sub, long))
    }

    #[test]
    fn completion_scripts_omit_compiled_out_commands_without_breaking_syntax() {
        let optional = ["tui", "setup", "init", "repl"];
        for shell in [
            ShellKind::Bash,
            ShellKind::Zsh,
            ShellKind::Fish,
            ShellKind::Powershell,
        ] {
            let script = completion_script(shell).unwrap();
            assert!(
                script.contains("init-lsp"),
                "{shell:?} dropped init-lsp:\n{script}"
            );
            assert!(
                !script.contains("____subcmd__"),
                "{shell:?} mangled a command name:\n{script}"
            );
            assert!(
                !script.contains("-l  -d"),
                "{shell:?} has an empty fish long option:\n{script}"
            );
            assert!(
                !script.contains("-a \"\""),
                "{shell:?} has an empty fish completion:\n{script}"
            );
            assert!(
                !script.contains("[CompletionResult]::new(''"),
                "{shell:?} has an empty PowerShell completion:\n{script}"
            );
            assert!(
                !script.contains("'lazyhand;'"),
                "{shell:?} has an empty PowerShell command:\n{script}"
            );
            assert!(
                script.lines().all(|line| line.trim() != "()"),
                "{shell:?} has an empty command list:\n{script}"
            );
            for name in optional {
                let enabled = match name {
                    "tui" => cfg!(feature = "tui"),
                    "setup" => cfg!(feature = "setup"),
                    "init" => cfg!(feature = "init"),
                    "repl" => cfg!(feature = "repl"),
                    _ => unreachable!(),
                };
                assert_eq!(
                    script_offers_command(&script, name),
                    enabled,
                    "{shell:?} completion for `{name}` (enabled={enabled})\n{script}"
                );
            }
            let offers_tui_flag = match shell {
                ShellKind::Fish => script.contains("-l tui "),
                _ => script.contains("--tui"),
            };
            assert_eq!(
                offers_tui_flag,
                cfg!(feature = "tui"),
                "{shell:?} --tui offer does not match the tui feature:\n{script}"
            );
            assert_script_parses(shell, &script);
        }
    }

    fn script_offers_command(script: &str, name: &str) -> bool {
        script.contains(&format!(",{name})"))
            || script.contains(&format!("'{name}:"))
            || script.contains(&format!("-a \"{name}\""))
            || script.contains(&format!("'{name}', '{name}'"))
            || script.contains(&format!(" {name} "))
    }

    fn assert_script_parses(shell: ShellKind, script: &str) {
        let (bin, args): (&str, &[&str]) = match shell {
            ShellKind::Bash => ("bash", &["-n"]),
            ShellKind::Zsh => ("zsh", &["-n"]),
            ShellKind::Fish => ("fish", &["--no-execute"]),
            ShellKind::Powershell => return,
        };
        let path = std::env::var_os("PATH").unwrap_or_default();
        let found = std::env::split_paths(&path).any(|dir| dir.join(bin).is_file());
        if !found {
            return;
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), script).unwrap();
        let status = std::process::Command::new(bin)
            .args(args)
            .arg(file.path())
            .status()
            .unwrap();
        assert!(
            status.success(),
            "{bin} rejected the {shell:?} completion script"
        );
    }

    #[test]
    fn scripts_name_each_shell() {
        let bash = completion_script(ShellKind::Bash).unwrap();
        assert!(bash.contains("lazyhand"), "{bash}");
        assert!(bash.contains("complete"), "{bash}");
        let zsh = completion_script(ShellKind::Zsh).unwrap();
        assert!(zsh.contains("#compdef lazyhand"), "{zsh}");
        let fish = completion_script(ShellKind::Fish).unwrap();
        assert!(fish.contains("complete -c lazyhand"), "{fish}");
        let powershell = completion_script(ShellKind::Powershell).unwrap();
        assert!(
            powershell.contains("Register-ArgumentCompleter"),
            "{powershell}"
        );
        assert!(powershell.contains("lazyhand"), "{powershell}");
    }

    #[test]
    fn install_receipt_uninstall_and_modified_file_protection() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = layout(tmp.path());
        let request = InstallRequest {
            shell: ShellKind::Zsh,
            layout: &layout,
            dir: None,
            force: false,
            dry_run: false,
            profile: None,
        };
        let installed = install(&request).unwrap();
        let text = installed.lines.join("\n");
        assert!(text.contains("installed zsh completions"), "{text}");
        assert!(text.contains("fpath=("), "{text}");
        let file = layout.home.join(".zsh/completions/_lazyhand");
        assert!(file.is_file());
        let receipt = layout.lazyhand.join("completions-receipt.json");
        assert!(receipt.is_file());

        let dry_report = install(&InstallRequest {
            shell: ShellKind::Bash,
            layout: &layout,
            dir: None,
            force: false,
            dry_run: true,
            profile: None,
        })
        .unwrap();
        assert!(
            dry_report
                .lines
                .iter()
                .any(|line| line.contains("would write"))
        );
        assert!(
            !layout
                .home
                .join(".local/share/bash-completion/completions/lazyhand")
                .exists()
        );

        std::fs::write(&file, "user changed\n").unwrap();
        let err = uninstall(&layout, Some(ShellKind::Zsh), false, false).unwrap_err();
        assert!(err.to_string().contains("modified"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "user changed\n");

        let removed = uninstall(&layout, Some(ShellKind::Zsh), true, false).unwrap();
        assert!(removed.lines.iter().any(|line| line.contains("removed")));
        assert!(!file.exists());
        assert!(!receipt.exists());
    }

    #[test]
    fn powershell_profile_block_is_removed_without_dropping_user_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = layout(tmp.path());
        let profile = tmp.path().join("profile.ps1");
        std::fs::write(&profile, "Write-Host 'keep'\n").unwrap();
        install(&InstallRequest {
            shell: ShellKind::Powershell,
            layout: &layout,
            dir: None,
            force: false,
            dry_run: false,
            profile: Some(profile.clone()),
        })
        .unwrap();
        let text = std::fs::read_to_string(&profile).unwrap();
        assert!(text.contains("Write-Host 'keep'"), "{text}");
        assert!(text.contains(PROFILE_BEGIN), "{text}");
        assert!(layout.lazyhand.join("lazyhand.ps1").is_file());

        uninstall(&layout, Some(ShellKind::Powershell), false, false).unwrap();
        let text = std::fs::read_to_string(&profile).unwrap();
        assert!(text.contains("Write-Host 'keep'"), "{text}");
        assert!(!text.contains(PROFILE_BEGIN), "{text}");
        assert!(!layout.lazyhand.join("lazyhand.ps1").exists());
    }
}
