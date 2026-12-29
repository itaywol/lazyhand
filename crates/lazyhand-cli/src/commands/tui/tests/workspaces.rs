use std::fs;

use clap::Parser;
use crossterm::event::KeyCode::*;

use super::super::workspaces::{Source, WorkspaceEntry, open};
use super::*;

fn parse(args: &[&str]) -> Result<Vec<WorkspaceEntry>> {
    let cli =
        crate::Cli::try_parse_from(["lazyhand", "tui"].into_iter().chain(args.iter().copied()))?;
    let crate::cli::Commands::Tui(args) = cli.command else {
        unreachable!()
    };
    args.entries()
}

#[test]
fn literal_paths_and_reserved_aliases() {
    let dir = tempfile::Builder::new()
        .prefix("literal=")
        .tempdir_in(".")
        .unwrap();
    let literal = dir.path().file_name().unwrap().to_str().unwrap();
    let entries = parse(&[
        literal,
        "one/app",
        "two/app",
        "app=./a=b",
        "./odd=name",
        "a-b_1=tools",
    ])
    .unwrap();
    let aliases: Vec<_> = entries.iter().map(|entry| entry.alias.as_str()).collect();
    assert_eq!(
        aliases,
        [literal, "app-2", "app-3", "app", "odd=name", "a-b_1"]
    );
    assert!(matches!(&entries[0].source, Source::Local(path) if path == Path::new(literal)));
    assert!(matches!(&entries[3].source, Source::Local(path) if path == Path::new("./a=b")));
    assert!(
        parse(&["a=one", "a=two"])
            .err()
            .unwrap()
            .to_string()
            .contains("duplicate workspace alias `a`")
    );
}

#[cfg(feature = "remote")]
#[test]
fn mixed_arguments_preserve_urls_and_scope_secret_names() {
    let entries = parse(&[
        "--connect",
        "https://host/base?a=b",
        "app=here",
        "--connect",
        "https://host:443",
        "--token",
        "server=SERVER_KEY",
        "--connect",
        "server=http://host:7420/x=y",
        "--token",
        "host:443=OTHER_KEY",
    ])
    .unwrap();
    assert_eq!(entries[0].alias, "app");
    assert_eq!(entries[1].alias, "host:443");
    assert_eq!(entries[2].alias, "host:443-2");
    assert!(matches!(&entries[1].source, Source::Remote {url, token}
        if url.as_str() == "https://host/base?a=b" && token.as_deref() == Some("OTHER_KEY")));
    assert!(matches!(
        &entries[2].source,
        Source::Remote { token: None, .. }
    ));
    assert!(matches!(&entries[3].source, Source::Remote {url, token}
        if url.as_str() == "http://host:7420/x=y" && token.as_deref() == Some("SERVER_KEY")));
    assert!(parse(&[".", "--token", "SINGLE", "--connect", "http://host"]).is_ok());
    for args in [
        vec!["app=.", "--connect", "app=http://host"],
        vec!["app=.", "--connect", "http://host", "--token", "app=KEY"],
        vec!["--connect", "http://host", "--token", "unknown=KEY"],
        vec!["--connect", "a=http://host", "--token", "a="],
        vec![
            "--connect",
            "http://a",
            "--connect",
            "http://b",
            "--token",
            "KEY",
        ],
    ] {
        let err = parse(&args).err().expect("invalid workspace arguments");
        assert!(!err.to_string().contains("KEY"));
    }
}

fn standalone(dir: &Path, label: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 1.0.0\n",
    )
    .unwrap();
    fs::write(
        dir.join("workflow.lua"),
        format!("function workflow.main()\n  return {{ source = '{label}' }}\nend\n"),
    )
    .unwrap();
}

async fn until(app: &mut App, ready: impl Fn(&App) -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            app.tick();
            if ready(app) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{}: {}", app.status, app.notice));
}

#[tokio::test]
async fn duplicate_local_names_keep_selection_runs_and_history_across_empty_groups() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = ["one", "empty", "two"].map(|name| tmp.path().join(name));
    standalone(&paths[0], "one");
    fs::create_dir(&paths[1]).unwrap();
    standalone(&paths[2], "two");
    let args = paths.each_ref().map(|p| p.to_str().unwrap());
    let mut app = App::from_catalogs(open(parse(&args).unwrap()).unwrap(), None);
    let screen = render(&mut app, 120, 30);
    assert!(
        screen.contains("empty") && screen.contains("local") && screen.contains("one / demo"),
        "{screen}"
    );
    assert_eq!(app.browse_count(), 3);
    for (idx, name) in ["one", "two"].into_iter().enumerate() {
        let dir = &paths[if idx == 0 { 0 } else { 2 }];
        app.launch_dir = dir.clone();
        app.run_dir_explicit = false;
        app.sync_run_target();
        assert_eq!(app.catalog().alias, name);
        press(&mut app, Enter);
        assert!(render(&mut app, 120, 30).contains("Run in"));
        send(
            &mut app,
            KeyEvent::new(Char('s'), crossterm::event::KeyModifiers::CONTROL),
        );
        until(&mut app, |app| app.live.is_none()).await;
        assert_eq!(app.status, "Ok");
        let runs = app
            .catalog()
            .history(app.pkg.as_ref().unwrap(), 10)
            .unwrap();
        assert_eq!(runs.len(), 1);
        assert!(
            runs[0]
                .path
                .starts_with(tmp.path().join(name).canonicalize().unwrap())
        );
        press(&mut app, Esc);
        press(&mut app, Down);
        if idx == 0 {
            assert_eq!(app.catalog().alias, "empty");
            assert!(app.pkg.is_none());
            press(&mut app, Down);
        }
    }
    press(&mut app, Char('h'));
    until(&mut app, |app| app.picker().is_some()).await;
    press(&mut app, Enter);
    press(&mut app, Enter);
    let replay = render(&mut app, 120, 30);
    assert!(replay.contains("source  one"), "{replay}");
    press(&mut app, Esc);
    press(&mut app, Char('w'));
    assert!(render(&mut app, 72, 30).contains("two / demo"));
    press(&mut app, Down);
    press(&mut app, Down);
    press(&mut app, Enter);
    assert_eq!(app.catalog().alias, "two");
}

#[test]
fn sidebar_groups_collapse_and_keep_the_selected_workflow_visible() {
    use KeyCode::*;
    let (_tmp, mut app) = fixture();
    let open = render(&mut app, 120, 30);
    for text in ["Workspaces", "local", "▾", "●", "first", "second", "◇ demo"] {
        assert!(open.contains(text), "{open}");
    }
    press(&mut app, Left);
    let collapsed = render(&mut app, 120, 30);
    assert!(
        collapsed.contains("▸") && collapsed.contains("first") && !collapsed.contains("second"),
        "{collapsed}"
    );
    press(&mut app, Down);
    assert_eq!(app.catalog().selected().unwrap().name, "second");
    let moved = render(&mut app, 120, 30);
    assert!(moved.contains("▾") && moved.contains("second"), "{moved}");
    press(&mut app, Char('w'));
    let picker = render(&mut app, 72, 30);
    assert!(picker.contains("Workspaces"), "{picker}");
    press(&mut app, Esc);
    press(&mut app, Right);
    assert!(render(&mut app, 120, 30).contains("◇ demo"));
}

#[test]
fn no_workspaces_or_workflows_have_no_synthetic_entries() {
    let dir = tempfile::tempdir().unwrap();
    for catalogs in [vec![], vec![Catalog::discover(dir.path()).unwrap()]] {
        let mut app = App::from_catalogs(catalogs, None);
        let screen = render(&mut app, 120, 30);
        assert!(
            screen.contains("Workspaces") && !screen.contains("root"),
            "{screen}"
        );
        assert!(app.catalogs.iter().all(|c| c.items.is_empty()));
        assert_eq!(app.browse_count(), 1);
        assert!(app.pkg.is_none());
        assert!(app.catalog().selected().is_err());
        assert!(screen.contains("No workflows"), "{screen}");
    }
}

#[cfg(all(feature = "remote", feature = "daemon"))]
#[tokio::test]
async fn daemon_clients_isolate_approvals_and_history_with_the_same_workflow_id() {
    use lazyhand_daemon::{DaemonOptions, RunningDaemon};
    use lazyhand_secrets::MapSecretProvider;
    use std::sync::Arc;

    async fn daemon(dir: &Path, token: &str) -> RunningDaemon {
        let workflow = dir.join("workflows/demo");
        fs::create_dir_all(&workflow).unwrap();
        fs::write(workflow.join("manifest.yaml"), "schema: lazyhand/1\nname: demo\nversion: 1.0.0\napprovals:\n  rules:\n    - action: fs.read\n      effect: ask\n").unwrap();
        fs::write(workflow.join("workflow.lua"), "function workflow.main()\n  local grant = permissions.request { action = 'fs.read', path = '.', reason = 'inspect' }\n  return { status = grant.status }\nend\n").unwrap();
        let config = dir.join("lazyhand.toml");
        fs::write(&config, "[daemon]\nstate_dir = 'state'\nroots = [{ id = 'shared', path = 'workflows' }]\n[daemon.auth]\nmethods = ['bearer']\n[daemon.auth.bearer]\ntoken_secret = 'AUTH'\n").unwrap();
        lazyhand_daemon::serve(DaemonOptions {
            config: Some(config),
            bind: Some("127.0.0.1:0".into()),
            secrets: Arc::new(MapSecretProvider::new().with("AUTH", token)),
            authenticators: vec![],
        })
        .await
        .unwrap()
    }

    let (tmp, local) = fixture();
    let a = daemon(&tmp.path().join("a"), "fixture-a").await;
    let b = daemon(&tmp.path().join("b"), "fixture-b").await;
    let mut catalogs = local.catalogs;
    catalogs[0].alias = "local-app".into();
    for (alias, addr, token) in [
        ("down", "127.0.0.1:0".parse().unwrap(), None),
        ("a", a.addr(), Some("FIRST")),
        ("b", b.addr(), Some("SECOND")),
        ("anonymous", a.addr(), None),
    ] {
        let url = format!("http://{addr}").parse().unwrap();
        let mut catalog = Catalog::watch(url, token.map(str::to_owned), false, || {
            Ok(Arc::new(
                MapSecretProvider::new()
                    .with("FIRST", "fixture-a")
                    .with("SECOND", "fixture-b")
                    .with("LAZYHAND_DAEMON_TOKEN", "fixture-a"),
            ))
        });
        catalog.alias = alias.into();
        catalogs.push(catalog);
    }
    let mut app = App::from_catalogs(catalogs, None);
    until(&mut app, |app| {
        app.catalogs[1..]
            .iter()
            .all(|c| c.offline().is_some() || c.client().is_ok())
    })
    .await;
    let shown = render(&mut app, 130, 35);
    for label in [
        "a",
        "b",
        "remote",
        "offline",
        "offline: unreachable",
        "offline: unauthorized",
    ] {
        assert!(shown.contains(label), "{shown}");
    }
    assert!(!shown.contains("fixture-"));
    let enabled = |app: &App, key| {
        keymap::resolve(app, KeyEvent::new(Char(key), KeyModifiers::NONE)).is_some()
    };
    assert!(enabled(&app, 'e') && enabled(&app, 'x') && enabled(&app, 'i'));
    press(&mut app, Down);
    press(&mut app, Down);
    assert!(enabled(&app, 'd') && enabled(&app, 'n'));
    press(&mut app, Down);
    assert_eq!(app.catalog().alias, "down");
    assert_eq!(app.catalog().offline(), Some("unreachable"));
    assert!(
        !['e', 'x', 'i', 'd', 'n']
            .into_iter()
            .any(|key| enabled(&app, key))
    );
    press(&mut app, Down);
    assert_eq!(app.catalog().alias, "a");
    assert!(
        !['e', 'x', 'i', 'd', 'n']
            .into_iter()
            .any(|key| enabled(&app, key))
    );
    let first = app.catalog().client().unwrap();
    press(&mut app, Down);
    assert_eq!(app.catalog().alias, "b");
    let second = app.catalog().client().unwrap();
    press(&mut app, Enter);
    until(&mut app, |app| app.prompt().is_some()).await;
    assert!(render(&mut app, 130, 35).contains("b / shared/demo"));
    assert!(first.runs().await.unwrap().is_empty());
    assert_eq!(second.approvals().await.unwrap().len(), 1);
    press(&mut app, Char('y'));
    until(&mut app, |app| app.live.is_none()).await;
    assert_eq!(app.status, "Ok");
    press(&mut app, Char('h'));
    until(&mut app, |app| app.picker().is_some()).await;
    let runs = second.runs().await.unwrap();
    assert!(render(&mut app, 130, 35).contains(&runs[0].id));
    assert!(first.runs().await.unwrap().is_empty());
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}

#[test]
fn sidebar_distinguishes_folder_from_source_shows_paths_and_widens_on_wide_screens() {
    let tmp = tempfile::tempdir().unwrap();
    let launch = tmp.path().join("itay");
    let source = tmp
        .path()
        .join("very-long-org-directory/sources/personal-workflows");
    fs::create_dir_all(&launch).unwrap();
    fs::create_dir_all(source.join("workflows/review")).unwrap();
    fs::create_dir_all(source.join("_drafts/draft-demo")).unwrap();
    fs::write(
        source.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['workflows/*']\n",
    )
    .unwrap();
    for (dir, name) in [
        (source.join("workflows/review"), "review"),
        (source.join("_drafts/draft-demo"), "draft-demo"),
    ] {
        fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 1.0.0\n"),
        )
        .unwrap();
        fs::write(dir.join("workflow.lua"), "function workflow.main() end\n").unwrap();
    }

    let mut folder = Catalog::discover(&launch).unwrap();
    folder.alias = "itay".into();
    let mut personal = Catalog::registered(&source).unwrap();
    personal.alias = "personal".into();
    let full_source_loc = personal.location();
    let mut app = App::from_catalogs(vec![folder, personal], None);

    let view = layout::View::default();
    let narrow_sidebar = 110 - view.content_width(110, true, false);
    let wide_sidebar = 160 - view.content_width(160, true, false);
    assert!(wide_sidebar > narrow_sidebar && narrow_sidebar >= 24);
    assert_eq!(view.content_width(100, true, false), 100);

    let narrow = render(&mut app, 110, 30);
    assert!(narrow.contains("○ itay folder"), "{narrow}");
    assert!(narrow.contains("● personal local"), "{narrow}");
    assert!(narrow.contains("personal-workflows"), "{narrow}");
    assert!(narrow.contains('…'), "{narrow}");
    assert!(narrow.contains("◇ draft-demo"), "{narrow}");

    let short_height = render(&mut app, 120, 10);
    assert!(
        short_height.contains("● personal local") && short_height.contains("review"),
        "{short_height}"
    );

    press(&mut app, Char('w'));
    let picker = render(&mut app, 56, 24);
    let flattened: String = picker
        .lines()
        .map(|line| line.trim().trim_matches('│').trim())
        .collect::<Vec<_>>()
        .join("");
    assert!(
        flattened.contains(&full_source_loc),
        "expected full path `{full_source_loc}` in small-screen picker:\n{picker}"
    );
    assert!(picker.contains("◇ draft-demo  ·  draft"), "{picker}");
    press(&mut app, Down);
    press(&mut app, Enter);
    assert_eq!(app.catalog().selected().unwrap().name, "draft-demo");
}

#[cfg(feature = "remote")]
#[test]
fn remote_catalog_shows_sanitized_origin_only_in_sidebar_and_picker() {
    let url: url::Url =
        "https://alice:super-secret@daemon.example.com:8443/v1/base?token=leak#frag"
            .parse()
            .unwrap();
    let mut remote = Catalog::remote_at(
        &url,
        vec![catalog::RemoteMeta {
            id: "ops/deploy".into(),
            name: "deploy".into(),
            description: None,
            quarantined: false,
            load_error: None,
            inputs: Default::default(),
        }],
    );
    remote.alias = "prod".into();
    assert_eq!(remote.location(), "https://daemon.example.com:8443");

    let mut app = App::from_catalogs(vec![remote], None);
    let sidebar = render(&mut app, 160, 24);
    assert!(sidebar.contains("☁ prod remote"), "{sidebar}");
    assert!(
        sidebar.contains("https://daemon.example.com:8443"),
        "{sidebar}"
    );
    for secret in ["alice", "super-secret", "/v1/base", "token=leak", "#frag"] {
        assert!(!sidebar.contains(secret), "{sidebar}");
    }

    press(&mut app, Char('w'));
    let picker = render(&mut app, 56, 24);
    assert!(
        picker.contains("https://daemon.example.com:8443"),
        "{picker}"
    );
    for secret in ["alice", "super-secret", "/v1/base", "token=leak", "#frag"] {
        assert!(!picker.contains(secret), "{picker}");
    }
}

#[test]
fn empty_navigation_wraps_in_both_directions_without_synthetic_workflows() {
    let tmp = tempfile::tempdir().unwrap();
    let empty = tmp.path().join("empty");
    let workspace = tmp.path().join("team");
    fs::create_dir(&empty).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::write(
        workspace.join("lazyhand.toml"),
        "[workspace]\nworkflows = ['workflows/*']\n",
    )
    .unwrap();
    let missing = Catalog::unavailable("missing".into(), tmp.path().join("missing"));
    let mut app = App::from_catalogs(
        vec![
            Catalog::discover(&empty).unwrap(),
            Catalog::registered(&workspace).unwrap(),
            missing,
        ],
        None,
    );
    assert_eq!(app.browse_count(), 3);
    for (key, expected) in [
        (Down, ["team", "missing", "empty"]),
        (Up, ["missing", "team", "empty"]),
    ] {
        for alias in expected {
            press(&mut app, key);
            assert_eq!(app.catalog().alias, alias);
            assert!(app.catalog().items.is_empty() && app.pkg.is_none());
        }
    }
    press(&mut app, Left);
    press(&mut app, Down);
    assert!(app.collapsed[0]);
    press(&mut app, Up);
    assert!(!app.collapsed[0]);
}

#[test]
fn empty_launch_folder_keeps_focus_and_target_across_ticks_and_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let launch = tmp.path().join("launch");
    let source = tmp.path().join("personal");
    let target = tmp.path().join("target-project");
    fs::create_dir(&launch).unwrap();
    fs::create_dir(&target).unwrap();
    standalone(&source, "review");
    let mut app = App::from_catalogs(
        vec![
            Catalog::discover(&launch).unwrap(),
            Catalog::discover(&source).unwrap(),
        ],
        None,
    );
    assert_eq!(app.browse_count(), 2);
    assert_eq!(app.catalog().alias, "personal");
    app.run_dir = target.canonicalize().unwrap();
    app.run_dir_explicit = true;
    app.sync_run_target();
    for key in [Down, Up] {
        press(&mut app, key);
        app.tick();
        assert_eq!(app.catalog().alias, "launch");
        app.reload().unwrap();
        app.tick();
        assert_eq!(app.catalog().alias, "launch");
        assert!(app.pkg.is_none());
        assert_eq!(app.run_dir, target.canonicalize().unwrap());
        press(&mut app, key);
        assert_eq!(app.catalog().alias, "personal");
        assert!(app.pkg.is_some() && app.run_dir_explicit);
        assert_eq!(
            app.inputs.run_dir_text(),
            target.canonicalize().unwrap().to_str()
        );
    }
}

#[test]
fn workspace_picker_from_empty_works_in_narrow_terminal_for_empty_and_populated_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let launch = tmp.path().join("launch-folder");
    let missing_path = tmp.path().join("gone-workspace");
    let source = tmp.path().join("personal-workflows");
    fs::create_dir_all(&launch).unwrap();
    standalone(&source, "personal");

    let mut folder = Catalog::discover(&launch).unwrap();
    folder.alias = "launch".into();
    let folder_loc = folder.location();
    let missing = Catalog::unavailable("missing".into(), missing_path);
    let missing_loc = missing.location();
    let mut personal = Catalog::discover(&source).unwrap();
    personal.alias = "personal".into();
    let personal_loc = personal.location();

    let mut app = App::from_catalogs(vec![folder, missing, personal], None);
    assert_eq!(app.catalog().alias, "personal");

    press(&mut app, Down);
    assert_eq!(app.catalog().alias, "launch");
    assert!(app.pkg.is_none());

    press(&mut app, Char('w'));
    assert_eq!(app.picker().map(|picker| picker.choice), Some(0));
    let picker = render(&mut app, 56, 24);
    let flattened: String = picker
        .lines()
        .map(|line| line.trim().trim_matches('│').trim())
        .collect::<Vec<_>>()
        .join("");
    for expected in [
        "launch / no workflows",
        "missing / unavailable",
        "personal / demo",
        folder_loc.as_str(),
        missing_loc.as_str(),
        personal_loc.as_str(),
    ] {
        assert!(
            flattened.contains(expected),
            "missing `{expected}`:\n{picker}"
        );
    }

    for (choice, alias) in ["missing", "personal", "launch"].into_iter().enumerate() {
        if choice > 0 {
            press(&mut app, Char('w'));
        }
        assert_eq!(app.picker().unwrap().choice, choice);
        press(&mut app, Down);
        press(&mut app, Enter);
        assert!(app.picker().is_none() && app.notice.is_empty());
        assert_eq!(app.catalog().alias, alias);
        assert_eq!(app.pkg.is_some(), alias == "personal");
    }

    #[cfg(feature = "remote")]
    {
        let url: url::Url =
            "https://alice:super-secret@daemon.example.com:8443/v1/base?token=leak#frag"
                .parse()
                .unwrap();
        let mut empty_remote = Catalog::remote_at(&url, Vec::new());
        empty_remote.alias = "prod".into();
        let mut empty_local = Catalog::discover(&launch).unwrap();
        empty_local.alias = "launch".into();
        let mut remote_app = App::from_catalogs(vec![empty_local, empty_remote], None);
        press(&mut remote_app, Char('w'));
        let picker = render(&mut remote_app, 56, 24);
        assert!(picker.contains("prod / connecting"), "{picker}");
        assert!(
            picker.contains("https://daemon.example.com:8443"),
            "{picker}"
        );
        for secret in ["alice", "super-secret", "/v1/base", "token=leak", "#frag"] {
            assert!(!picker.contains(secret), "{picker}");
        }
        press(&mut remote_app, Down);
        press(&mut remote_app, Enter);
        assert_eq!(remote_app.catalog().alias, "prod");
        assert!(remote_app.catalog().is_remote());
        assert!(remote_app.catalog().items.is_empty());
    }
}

#[cfg(all(feature = "remote", feature = "daemon"))]
#[tokio::test]
async fn remote_startup_selects_first_workflow_and_empty_selection_persists_across_poll() {
    use lazyhand_daemon::DaemonOptions;
    use lazyhand_secrets::MapSecretProvider;
    use std::sync::Arc;

    let tmp = tempfile::tempdir().unwrap();
    let daemon_dir = tmp.path().join("daemon");
    let workflow = daemon_dir.join("workflows/demo");
    fs::create_dir_all(&workflow).unwrap();
    fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: demo\nversion: 1.0.0\n",
    )
    .unwrap();
    fs::write(
        workflow.join("workflow.lua"),
        "function workflow.main() return {} end\n",
    )
    .unwrap();
    let config = daemon_dir.join("lazyhand.toml");
    fs::write(
        &config,
        "[daemon]\nstate_dir = 'state'\nroots = [{ id = 'shared', path = 'workflows' }]\n",
    )
    .unwrap();
    let running = lazyhand_daemon::serve(DaemonOptions {
        config: Some(config),
        bind: Some("127.0.0.1:0".into()),
        secrets: Arc::new(MapSecretProvider::new()),
        authenticators: vec![],
    })
    .await
    .unwrap();

    let mut down = Catalog::watch("http://127.0.0.1:0".parse().unwrap(), None, false, || {
        Ok(Arc::new(MapSecretProvider::new()))
    });
    down.alias = "down".into();
    let mut live = Catalog::watch(
        format!("http://{}", running.addr()).parse().unwrap(),
        None,
        false,
        || Ok(Arc::new(MapSecretProvider::new())),
    );
    live.alias = "live".into();

    let mut app = App::from_catalogs(vec![down, live], None);
    assert_eq!(app.browse_count(), 2);
    until(&mut app, |app| {
        app.catalog().alias == "live" && !app.catalog().items.is_empty()
    })
    .await;
    assert_eq!(app.catalog().selected().unwrap().name, "shared/demo");

    press(&mut app, Down);
    assert_eq!(app.catalog().alias, "down");
    until(&mut app, |app| app.catalogs[0].offline().is_some()).await;
    for _ in 0..5 {
        app.tick();
        tokio::task::yield_now().await;
    }
    assert_eq!(app.catalog().alias, "down");
    assert!(app.catalog().items.is_empty());
    assert!(app.pkg.is_none());

    press(&mut app, Char('w'));
    let picker = render(&mut app, 56, 24);
    assert!(picker.contains("down / offline: unreachable"), "{picker}");
    assert!(picker.contains("live / shared/demo"), "{picker}");
    press(&mut app, Down);
    press(&mut app, Enter);
    assert_eq!(app.catalog().alias, "live");

    running.shutdown().await.unwrap();
}
