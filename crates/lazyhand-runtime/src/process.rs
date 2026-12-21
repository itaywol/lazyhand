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
    use std::time::Duration;

    use super::*;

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

        let mut gone = false;
        for _ in 0..20 {
            if rustix::process::test_kill_process(sleep_pid).is_err() {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(gone, "grandchild {sleep_pid} was still running");
    }
}
