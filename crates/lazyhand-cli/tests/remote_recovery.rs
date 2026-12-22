#![cfg(all(feature = "remote", feature = "daemon"))]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn lazyhand_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lazyhand"))
}

fn write_harness(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        "schema: lazyhand/1\nname: ask\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("harness.lua"),
        "function harness.main()\n  local reply = input.ask { prompt = \"Approve deploy?\", timeout = \"60s\" }\n  return { status = reply.status, value = reply.value }\nend\n",
    )
    .unwrap();
}

fn spawn_daemon(config: &Path) -> Child {
    let mut child = Command::new(lazyhand_bin())
        .args(["daemon", "--config"])
        .arg(config)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let health = Command::new(lazyhand_bin())
            .args([
                "remote",
                "--url",
                &format!("http://127.0.0.1:{}", port_of(config)),
                "health",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        if health.success() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("daemon did not become healthy");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child
}

fn port_of(config: &Path) -> u16 {
    let text = std::fs::read_to_string(config).unwrap();
    text.split("127.0.0.1:")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .and_then(|port| port.parse().ok())
        .expect("bind port")
}

fn runs_json(port: u16) -> String {
    let output = Command::new(lazyhand_bin())
        .args([
            "remote",
            "--url",
            &format!("http://127.0.0.1:{port}"),
            "runs",
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn run_remote_ends_interrupted_after_daemon_kill_and_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    write_harness(&root.join("ask"));
    let state = tmp.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let config = tmp.path().join("lazyhand.toml");
    std::fs::write(
        &config,
        format!(
            "[daemon]\nbind = \"127.0.0.1:{port}\"\nstate_dir = \"{}\"\nroots = [{{ id = \"local\", path = \"{}\" }}]\n",
            state.display(),
            root.display()
        ),
    )
    .unwrap();

    let mut daemon = spawn_daemon(&config);
    let mut remote = Command::new(lazyhand_bin())
        .args([
            "run",
            "--remote",
            &format!("http://127.0.0.1:{port}"),
            "local/ask",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if runs_json(port).contains("\"status\": \"running\"") {
            break;
        }
        if Instant::now() >= deadline {
            let _ = remote.kill();
            let _ = daemon.kill();
            panic!("remote run did not start");
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    daemon.kill().unwrap();
    let _ = daemon.wait();
    let mut daemon = spawn_daemon(&config);

    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = remote.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = remote.kill();
            let _ = daemon.kill();
            panic!("run --remote did not exit after daemon restart");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    use std::io::Read;
    remote
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    remote
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    let _ = daemon.kill();
    let _ = daemon.wait();

    assert!(!status.success(), "stdout={stdout}\nstderr={stderr}");
    assert!(
        stderr.contains("interrupted") || stdout.contains("interrupted"),
        "stdout={stdout}\nstderr={stderr}"
    );
}
