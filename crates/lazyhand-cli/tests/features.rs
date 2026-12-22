use assert_cmd::Command as AssertCommand;

fn lazyhand() -> AssertCommand {
    AssertCommand::new(env!("CARGO_BIN_EXE_lazyhand"))
}

fn help_lists(help: &str, name: &str) -> bool {
    help.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with(name)
            && trimmed
                .get(name.len()..)
                .is_some_and(|rest| rest.starts_with([' ', '\t']))
    })
}

#[test]
fn help_lists_core_commands_and_only_compiled_optional_commands() {
    let output = lazyhand()
        .arg("--help")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let help = String::from_utf8(output).unwrap();
    for name in [
        "new",
        "check",
        "run",
        "test",
        "providers",
        "completions",
        "graph",
        "workflow",
        "grants",
        "spec",
        "schema",
        "mcp",
    ] {
        assert!(help_lists(&help, name), "missing `{name}` in:\n{help}");
    }
    for heading in [
        "Getting started:",
        "Build and run:",
        "Inspect:",
        "Drafts / permissions:",
        "Integrations:",
    ] {
        assert!(help.contains(heading), "missing `{heading}` in:\n{help}");
    }
    assert_eq!(
        help.contains("Remote:"),
        cfg!(feature = "daemon") || cfg!(feature = "remote"),
        "{help}"
    );
    assert_eq!(
        help_lists(&help, "init-lsp"),
        !cfg!(feature = "setup"),
        "{help}"
    );
    assert_eq!(help_lists(&help, "tui"), cfg!(feature = "tui"), "{help}");
    assert_eq!(
        help_lists(&help, "setup"),
        cfg!(feature = "setup"),
        "{help}"
    );
    assert_eq!(help_lists(&help, "init"), cfg!(feature = "setup"), "{help}");
    assert_eq!(help_lists(&help, "repl"), cfg!(feature = "repl"), "{help}");
    assert_eq!(
        help_lists(&help, "daemon"),
        cfg!(feature = "daemon"),
        "{help}"
    );
    assert_eq!(
        help_lists(&help, "remote"),
        cfg!(feature = "remote"),
        "{help}"
    );
}

#[test]
fn compiled_out_subcommands_explain_the_rebuild() {
    for (command, feature, enabled) in [
        ("tui", "tui", cfg!(feature = "tui")),
        ("setup", "setup", cfg!(feature = "setup")),
        ("init", "setup", cfg!(feature = "setup")),
        ("repl", "repl", cfg!(feature = "repl")),
        ("daemon", "daemon", cfg!(feature = "daemon")),
        ("remote", "remote", cfg!(feature = "remote")),
    ] {
        let message =
            format!("{command} is not included in this build (rebuild with --features {feature})");
        let output = lazyhand()
            .args([command, "--flag"])
            .assert()
            .failure()
            .get_output()
            .stderr
            .clone();
        let stderr = String::from_utf8(output).unwrap();
        if enabled {
            assert!(
                !stderr.contains("is not included in this build"),
                "{command} is compiled in, stderr:\n{stderr}"
            );
        } else {
            assert!(stderr.contains(&message), "{stderr}");
        }
    }
}

#[test]
fn explicit_run_tui_follows_the_tui_feature() {
    let output = lazyhand()
        .args(["run", "--tui"])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let stderr = String::from_utf8(output).unwrap();
    let message = "tui is not included in this build (rebuild with --features tui)";
    if cfg!(feature = "tui") {
        assert!(!stderr.contains(message), "{stderr}");
    } else {
        assert!(stderr.contains(message), "{stderr}");
    }
}

#[test]
fn bash_completions_omit_compiled_out_commands() {
    let output = lazyhand()
        .args(["completions", "bash"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let script = String::from_utf8(output).unwrap();
    assert!(script.contains("init-lsp"), "{script}");
    assert!(!script.contains("____subcmd__"), "{script}");
    for (name, enabled) in [
        ("tui", cfg!(feature = "tui")),
        ("setup", cfg!(feature = "setup")),
        ("init", cfg!(feature = "setup")),
        ("repl", cfg!(feature = "repl")),
        ("daemon", cfg!(feature = "daemon")),
        ("remote", cfg!(feature = "remote")),
        ("check", true),
        ("run", true),
    ] {
        let offered = script.contains(&format!(",{name})"))
            || script.contains(&format!(" {name} "))
            || script.contains(&format!("'{name}:"))
            || script.contains(&format!("-a \"{name}\""));
        assert_eq!(offered, enabled, "{name} in completions:\n{script}");
    }
}

#[cfg(not(feature = "tui"))]
#[test]
fn compiled_out_tui_help_uses_the_rebuild_error() {
    let message = "tui is not included in this build (rebuild with --features tui)";
    for args in [["tui", "--help"], ["help", "tui"]] {
        let output = lazyhand()
            .args(args)
            .assert()
            .failure()
            .get_output()
            .stderr
            .clone();
        let stderr = String::from_utf8(output).unwrap();
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
}

#[cfg(not(feature = "daemon"))]
#[test]
fn compiled_out_daemon_help_uses_the_rebuild_error() {
    let message = "daemon is not included in this build (rebuild with --features daemon)";
    for args in [["daemon", "--help"], ["help", "daemon"]] {
        let output = lazyhand()
            .args(args)
            .assert()
            .failure()
            .get_output()
            .stderr
            .clone();
        let stderr = String::from_utf8(output).unwrap();
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
}

#[cfg(not(feature = "remote"))]
#[test]
fn compiled_out_remote_help_uses_the_rebuild_error() {
    let message = "remote is not included in this build (rebuild with --features remote)";
    for args in [["remote", "--help"], ["help", "remote"]] {
        let output = lazyhand()
            .args(args)
            .assert()
            .failure()
            .get_output()
            .stderr
            .clone();
        let stderr = String::from_utf8(output).unwrap();
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
}
