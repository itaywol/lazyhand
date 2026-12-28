pub(crate) mod isolation;

use tokio::process::{Child, Command};

/// Put `cmd` in its own process group on Unix so cancellation can reach grandchildren.
pub fn isolate_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

/// Kills the child's process group on drop unless [`ProcessGroupGuard::disarm`] ran.
///
/// The run future is dropped when the engine's cancel `select` fires, before
/// `terminate_child` can run. `Child`'s `kill_on_drop` only signals the direct pid.
pub struct ProcessGroupGuard {
    #[cfg(unix)]
    pid: Option<rustix::process::Pid>,
    armed: bool,
}

impl ProcessGroupGuard {
    pub fn arm(child: &Child) -> Self {
        #[cfg(unix)]
        {
            let pid = child
                .id()
                .and_then(|raw| rustix::process::Pid::from_raw(raw as i32));
            Self {
                pid,
                armed: pid.is_some(),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = child;
            Self { armed: false }
        }
    }

    /// The child has exited and its grandchildren are done. Skip the group kill.
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}

/// Stop `child` and, on Unix, every process in its group.
pub async fn terminate_child(child: &mut Child) {
    #[cfg(unix)]
    kill_process_group(child);
    let _ = child.kill().await;
    let _ = child.wait().await;
}

#[cfg(unix)]
fn kill_process_group(child: &Child) {
    let Some(raw) = child.id() else {
        return;
    };
    let Some(pid) = rustix::process::Pid::from_raw(raw as i32) else {
        return;
    };
    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use camino::Utf8Path;
    use lazyhand_format::WorkflowPackage;
    use lazyhand_providers::ProviderRegistry;
    use lazyhand_secrets::MapSecretProvider;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{RunOptions, RunStatus, Runtime};

    #[tokio::test]
    async fn terminate_child_kills_grandchildren() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("sleep 60 & echo $!; wait")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        isolate_process_group(&mut cmd);
        let mut child = cmd.spawn().expect("spawn sh");
        let child_pid = rustix::process::Pid::from_raw(child.id().expect("pid") as i32).unwrap();
        let pgid = rustix::process::getpgid(Some(child_pid)).expect("pgid");
        assert_eq!(pgid, child_pid);

        let stdout = child.stdout.take().expect("stdout");
        let mut reader = tokio::io::BufReader::new(stdout);
        let mut line = String::new();
        tokio::time::timeout(
            Duration::from_secs(2),
            tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
        )
        .await
        .expect("read timeout")
        .expect("read pid");
        let sleep_pid: i32 = line.trim().parse().expect("sleep pid");
        let sleep_pid = rustix::process::Pid::from_raw(sleep_pid).expect("sleep pid");

        terminate_child(&mut child).await;

        assert_dead(&[sleep_pid.as_raw_pid()]).await;
    }

    #[tokio::test]
    async fn cancelling_a_run_kills_shell_grandchildren() {
        let tmp = tempfile::tempdir().unwrap();
        let pidfile = tmp.path().join("pids");
        let pid_literal = pidfile.display().to_string().replace('\'', "");
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            "schema: lazyhand/1\nname: sleepers\nversion: 0.1.0\ngrants:\n  - action: shell.run\n    when: { program: [\"sh\"] }\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            format!(
                "function workflow.main()\n  shell.run {{\n    program = \"sh\",\n    args = {{ \"-c\", \"sleep 30 & echo $! >> '{pid_literal}'; sleep 30 & echo $! >> '{pid_literal}'; wait\" }},\n  }}\n  return {{}}\nend\n"
            ),
        )
        .unwrap();
        let pkg = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        let cancel = CancellationToken::new();
        let rt = Runtime::new(
            ProviderRegistry::new(),
            std::sync::Arc::new(MapSecretProvider::new()),
        );
        let run_cancel = cancel.clone();
        let run = tokio::spawn(async move {
            rt.run(
                &pkg,
                RunOptions {
                    cancel: run_cancel,
                    ..Default::default()
                },
            )
            .await
        });

        let pids = wait_pids(&pidfile).await;
        assert_eq!(pids.len(), 2, "{pids:?}");
        cancel.cancel();
        let result = run.await.unwrap().unwrap();
        assert_eq!(result.status, RunStatus::Cancelled);
        assert_dead(&pids).await;
    }

    async fn wait_pids(path: &std::path::Path) -> Vec<i32> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                let pids: Vec<i32> = text
                    .lines()
                    .filter_map(|line| line.trim().parse().ok())
                    .collect();
                if pids.len() >= 2 {
                    return pids;
                }
            }
            assert!(
                Instant::now() < deadline,
                "grandchild pids were not recorded"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn assert_dead(pids: &[i32]) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let alive: Vec<i32> = pids
                .iter()
                .copied()
                .filter(|pid| {
                    rustix::process::Pid::from_raw(*pid)
                        .is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok())
                })
                .collect();
            if alive.is_empty() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "grandchildren still running: {alive:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
