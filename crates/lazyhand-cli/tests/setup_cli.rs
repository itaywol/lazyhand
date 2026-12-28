use std::path::PathBuf;

use assert_cmd::Command as AssertCommand;
use predicates::prelude::*;

fn lazyhand_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lazyhand"))
}

fn isolated(root: &std::path::Path) -> AssertCommand {
    let mut cmd = AssertCommand::new(lazyhand_bin());
    cmd.env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("xdg"))
        .env("XDG_DATA_HOME", root.join("home/.local/share"))
        .env("LAZYHAND_CONFIG_DIR", root.join("xdg/lazyhand"))
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .env_remove("PROFILE");
    cmd
}

#[cfg(feature = "setup")]
fn vscode_settings(root: &std::path::Path) -> PathBuf {
    let config = if cfg!(target_os = "macos") {
        root.join("home/Library/Application Support")
    } else {
        root.join("xdg")
    };
    config.join("Code/User/settings.json")
}

#[test]
fn completions_print_install_protect_and_uninstall() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    for (shell, marker) in [
        ("bash", "complete"),
        ("zsh", "#compdef lazyhand"),
        ("fish", "complete -c lazyhand"),
        ("powershell", "Register-ArgumentCompleter"),
    ] {
        isolated(root)
            .args(["completions", shell])
            .assert()
            .success()
            .stdout(predicate::str::contains(marker))
            .stdout(predicate::str::contains("lazyhand"));
    }

    isolated(root)
        .env("SHELL", "/bin/not-a-shell")
        .arg("completions")
        .assert()
        .failure()
        .stderr(predicate::str::contains("could not detect shell"));

    isolated(root)
        .env("SHELL", "/bin/zsh")
        .arg("completions")
        .assert()
        .success()
        .stdout(predicate::str::contains("#compdef lazyhand"));

    let zsh = root.join("home/.zsh/completions/_lazyhand");
    isolated(root)
        .args(["completions", "zsh", "--install", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("would write"));
    assert!(!zsh.exists());

    isolated(root)
        .args(["completions", "zsh", "--install"])
        .assert()
        .success()
        .stdout(predicate::str::contains("installed zsh completions"))
        .stdout(predicate::str::contains("fpath=("));
    assert!(zsh.is_file());
    assert!(root.join("xdg/lazyhand/completions-receipt.json").is_file());
    #[cfg(feature = "setup")]
    {
        isolated(root)
            .args(["setup", "status"])
            .assert()
            .success()
            .stdout(predicate::str::contains("zsh: installed"))
            .stdout(predicate::str::contains("editors:"))
            .stdout(predicate::str::contains("lua-language-server:"))
            .stdout(predicate::str::contains("schemas:"));
    }

    std::fs::write(&zsh, "user changed this file\n").unwrap();
    isolated(root)
        .args(["completions", "zsh", "--uninstall"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("modified"));
    assert_eq!(
        std::fs::read_to_string(&zsh).unwrap(),
        "user changed this file\n"
    );

    isolated(root)
        .args(["completions", "zsh", "--uninstall", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("would keep modified"));
    assert!(zsh.is_file());

    isolated(root)
        .args(["completions", "zsh", "--uninstall", "--force"])
        .assert()
        .success()
        .stdout(predicate::str::contains("removed"));
    assert!(!zsh.exists());
}

#[test]
fn powershell_install_keeps_profile_lines_outside_the_block() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let profile = root.join("profile.ps1");
    std::fs::write(&profile, "Write-Host 'keep'\n").unwrap();
    isolated(root)
        .env("PROFILE", &profile)
        .args(["completions", "powershell", "--install"])
        .assert()
        .success()
        .stdout(predicate::str::contains("PowerShell profile"));
    let text = std::fs::read_to_string(&profile).unwrap();
    assert!(text.contains("Write-Host 'keep'"), "{text}");
    assert!(text.contains("# >>> lazyhand completions >>>"), "{text}");
    assert!(root.join("xdg/lazyhand/lazyhand.ps1").is_file());

    isolated(root)
        .env("PROFILE", &profile)
        .args(["completions", "powershell", "--uninstall"])
        .assert()
        .success();
    let text = std::fs::read_to_string(&profile).unwrap();
    assert!(text.contains("Write-Host 'keep'"), "{text}");
    assert!(!text.contains("lazyhand completions"), "{text}");
    assert!(!root.join("xdg/lazyhand/lazyhand.ps1").exists());
}

#[cfg(feature = "setup")]
#[test]
fn setup_editors_merge_jsonc_and_uninstall_only_managed_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = root.join("code.log");
    let installed = root.join("installed.txt");
    std::fs::write(
        bin.join("code"),
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$CODE_LOG\"\nif [ \"$1\" = \"--list-extensions\" ]; then\n  if [ -f \"$CODE_INSTALLED\" ]; then cat \"$CODE_INSTALLED\"; fi\n  exit 0\nfi\nif [ \"$1\" = \"--install-extension\" ]; then\n  echo \"$2\" >> \"$CODE_INSTALLED\"\n  exit 0\nfi\nexit 0\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(bin.join("code")).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(0o755);
        std::fs::set_permissions(bin.join("code"), perms).unwrap();
    }

    let settings = vscode_settings(root);
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(
        &settings,
        "{\n  // keep me\n  \"editor.tabSize\": 2,\n  \"yaml.schemas\": {\n    \"other.json\": \"other.yaml\",\n  },\n}\n",
    )
    .unwrap();

    let path = std::env::var("PATH")
        .map(|path| format!("{}:{path}", bin.display()))
        .unwrap_or_else(|_| bin.display().to_string());
    isolated(root)
        .env("PATH", &path)
        .env("CODE_LOG", &log)
        .env("CODE_INSTALLED", &installed)
        .args(["setup", "editors", "--non-interactive", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("would update"));
    assert!(!log.exists());
    let unchanged = std::fs::read_to_string(&settings).unwrap();
    assert!(unchanged.contains("other.json"), "{unchanged}");
    assert!(!unchanged.contains("Lua.workspace.library"), "{unchanged}");

    isolated(root)
        .env("PATH", &path)
        .env("CODE_LOG", &log)
        .env("CODE_INSTALLED", &installed)
        .args(["setup", "editors", "--non-interactive"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "installed VS Code extension sumneko.lua",
        ))
        .stdout(predicate::str::contains("backed up"));
    let merged = std::fs::read_to_string(&settings).unwrap();
    assert!(merged.contains("// keep me"), "{merged}");
    assert!(merged.contains("\"editor.tabSize\": 2"), "{merged}");
    assert!(
        merged.contains("\"other.json\": \"other.yaml\""),
        "{merged}"
    );
    assert!(merged.contains("manifest.schema.json"), "{merged}");
    assert!(merged.contains("lazyhand.toml.schema.json"), "{merged}");
    assert!(merged.contains("Lua.workspace.library"), "{merged}");
    let installed_text = std::fs::read_to_string(&installed).unwrap();
    assert!(installed_text.contains("sumneko.lua"), "{installed_text}");
    assert!(
        installed_text.contains("redhat.vscode-yaml"),
        "{installed_text}"
    );
    assert!(
        installed_text.contains("tamasfe.even-better-toml"),
        "{installed_text}"
    );
    let backups = std::fs::read_dir(settings.parent().unwrap())
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .ok()
                .and_then(|entry| entry.file_name().into_string().ok())
                .is_some_and(|name| name.contains(".bak-"))
        })
        .count();
    assert_eq!(backups, 1);

    isolated(root)
        .env("PATH", &path)
        .env("CODE_LOG", &log)
        .env("CODE_INSTALLED", &installed)
        .args(["setup", "editors", "--non-interactive"])
        .assert()
        .success()
        .stdout(predicate::str::contains("already up to date"))
        .stdout(predicate::str::contains("skipped installed"));
    let backups_again = std::fs::read_dir(settings.parent().unwrap())
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .ok()
                .and_then(|entry| entry.file_name().into_string().ok())
                .is_some_and(|name| name.contains(".bak-"))
        })
        .count();
    assert_eq!(backups_again, 1);

    isolated(root)
        .env("PATH", &path)
        .args(["setup", "editors", "--uninstall"])
        .assert()
        .success()
        .stdout(predicate::str::contains("removed lazyhand keys"));
    let restored = std::fs::read_to_string(&settings).unwrap();
    assert!(restored.contains("// keep me"), "{restored}");
    assert!(restored.contains("\"editor.tabSize\": 2"), "{restored}");
    assert!(
        restored.contains("\"other.json\": \"other.yaml\""),
        "{restored}"
    );
    assert!(!restored.contains("manifest.schema.json"), "{restored}");
    assert!(!restored.contains("Lua.workspace.library"), "{restored}");
    assert!(!restored.contains("evenBetterToml"), "{restored}");
}

#[cfg(feature = "setup")]
#[test]
fn setup_print_lsp_workspace_and_noninteractive_init_new() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    isolated(root)
        .args(["setup"])
        .assert()
        .success()
        .stdout(predicate::str::contains("shell:"))
        .stdout(predicate::str::contains("schemas:"));
    isolated(root)
        .args(["setup", "editors", "--print"])
        .assert()
        .success()
        .stdout(predicate::str::contains("vim.lsp.config(\"lua_ls\""))
        .stdout(predicate::str::contains("# Zed"))
        .stdout(predicate::str::contains("# Helix"))
        .stdout(predicate::str::contains("brew install lua-language-server"));

    let project = root.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        project.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(
        project.join("workflow.lua"),
        "function workflow.main() return {} end\n",
    )
    .unwrap();
    isolated(root)
        .args(["setup", "lsp"])
        .assert()
        .success()
        .stdout(predicate::str::contains("shared editor assets"));
    let share = root.join("home/.local/share/lazyhand");
    assert!(share.join("schemas/lazyhand.toml.schema.json").is_file());
    assert!(share.join("schemas/manifest.schema.json").is_file());
    assert!(share.join("lua/lazyhand.d.lua").is_file());
    isolated(root)
        .args(["setup", "lsp", "--local", project.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("lazyhand.toml.schema.json"));
    assert!(project.join("lazyhand.toml.schema.json").is_file());
    assert!(project.join("manifest.schema.json").is_file());
    assert!(project.join("lazyhand.d.lua").is_file());

    let workspace = root.join("ws");
    isolated(root)
        .env("PATH", "/usr/bin:/bin")
        .args([
            "setup",
            "editors",
            "--workspace",
            "--non-interactive",
            "--dir",
            workspace.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(".vscode/settings.json"))
        .stdout(predicate::str::contains(".vscode/extensions.json"));
    let vscode = std::fs::read_to_string(workspace.join(".vscode/settings.json")).unwrap();
    assert!(vscode.contains("yaml.schemas"), "{vscode}");
    assert!(
        vscode.contains("evenBetterToml.schema.associations"),
        "{vscode}"
    );
    let extensions = std::fs::read_to_string(workspace.join(".vscode/extensions.json")).unwrap();
    assert!(extensions.contains("sumneko.lua"), "{extensions}");

    std::fs::write(
        workspace.join(".vscode/settings.json"),
        "{\"keep\": true}\n",
    )
    .unwrap();
    isolated(root)
        .args([
            "setup",
            "editors",
            "--workspace",
            "--dir",
            workspace.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("left existing"));
    assert_eq!(
        std::fs::read_to_string(workspace.join(".vscode/settings.json")).unwrap(),
        "{\"keep\": true}\n"
    );

    let fresh = root.join("fresh");
    isolated(root)
        .args([
            "new",
            fresh.to_str().unwrap(),
            "--non-interactive",
            "--template",
            "bare",
        ])
        .assert()
        .success();
    assert!(!fresh.join(".vscode").exists());
    let toml = std::fs::read_to_string(fresh.join("lazyhand.toml")).unwrap();
    assert!(
        toml.contains("#:schema ") && toml.contains("lazyhand.toml.schema.json"),
        "{toml}"
    );

    let port = spawn_ok();
    let base = format!("http://127.0.0.1:{port}/v1");
    isolated(root)
        .env_remove("LAZYHAND_DATA_DIR")
        .args([
            "init",
            "--non-interactive",
            "--provider",
            "openai",
            "--base-url",
            &base,
            "--key-stdin",
        ])
        .write_stdin("sk-test")
        .assert()
        .success()
        .stdout(predicate::str::contains("verify: PASS"))
        .stdout(predicate::str::contains("Next: lazyhand new my-workflows"));
    assert!(!vscode_settings(root).exists());
    assert!(share.join("workflows/evolve/manifest.yaml").is_file());
    assert!(share.join("workflows/evolve/workflow.lua").is_file());
}

#[cfg(feature = "setup")]
fn spawn_ok() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(5) {
            match listener.accept() {
                Ok((mut sock, _)) => {
                    let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(1)));
                    let mut buf = [0u8; 2048];
                    let _ = std::io::Read::read(&mut sock, &mut buf);
                    let body = b"{\"data\":[]}";
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = std::io::Write::write_all(&mut sock, header.as_bytes());
                    let _ = std::io::Write::write_all(&mut sock, body);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });
    port
}
