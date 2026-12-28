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
    assert_eq!(app.item_count(), 2);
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
        press(&mut app, Down);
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
        assert_eq!(app.item_count(), 0);
        assert!(screen.contains("evolve / Ctrl+P to create"), "{screen}");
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
