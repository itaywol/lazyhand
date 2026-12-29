use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::stream;

const PROMPT_FILE: &str = "/tmp/lazyhand-prompt";
const NIX_LD_LIB: &str = "/run/current-system/sw/share/nix-ld/lib";
const NIX_LD: &str = "/run/current-system/sw/share/nix-ld/lib/ld.so";

const CONFIG: &str = r#"
[auth]
preferred_method = "oidc"
disable_api_key_auth = true
[cli]
auto_update = false
use_leader = false
[compat.claude]
hooks = false
mcps = false
[compat.cursor]
hooks = false
mcps = false
[workflows]
enabled = false
"#;

const POLICY: &str = r#"
[profiles.lazyhand]
extends = "minimal"
read_only = ["/nix/store", "/opt/lazyhand/bin"]
"#;

const SYSTEM_PATHS: &[&str] = &[
    "/nix/store",
    "/run/current-system/sw/bin",
    "/usr",
    "/lib",
    "/lib64",
    "/bin",
    "/etc/ssl",
    "/etc/ca-certificates",
    "/etc/pki",
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/nsswitch.conf",
    "/etc/ld.so.cache",
    "/etc/grok",
];

#[cfg(target_os = "linux")]
fn sandbox_user(cmd: &mut Command, dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let meta = dir.metadata()?;
    let (uid, gid) = (meta.uid(), meta.gid());
    let passwd = dir.join("passwd");
    let group = dir.join("group");
    std::fs::write(
        &passwd,
        format!("lh:x:{uid}:{gid}:Lazyhand:/home/lh:/bin/sh\n"),
    )?;
    std::fs::write(&group, format!("lh:x:{gid}:\n"))?;
    cmd.arg("--ro-bind")
        .arg(passwd)
        .arg("/etc/passwd")
        .arg("--ro-bind")
        .arg(group)
        .arg("/etc/group")
        .args(["--setenv", "USER", "lh", "--setenv", "LOGNAME", "lh"]);
    Ok(())
}

#[derive(Clone)]
pub(super) struct Launcher {
    pub(super) bwrap: PathBuf,
    pub(super) grok: PathBuf,
    pub(super) home: PathBuf,
}

fn trusted_binary(name: &str) -> Result<PathBuf, String> {
    let binary = which::which(name)
        .ok()
        .and_then(|path| path.canonicalize().ok())
        .ok_or_else(|| format!("Grok Build needs `{name}` on PATH"))?;
    let installed = ["/nix/store", "/usr/bin", "/usr/local/bin", "/bin"]
        .iter()
        .any(|dir| binary.starts_with(dir));
    let personal = name == "grok"
        && std::env::home_dir().is_some_and(|home| {
            [".grok/bin", ".local/bin"]
                .iter()
                .any(|dir| binary.starts_with(home.join(dir)))
        });
    let executable = binary.file_name().and_then(|v| v.to_str());
    let expected =
        executable == Some(name) || (name == "grok" && executable == Some("grok-launcher"));
    if !expected || (!installed && !personal) {
        return Err(format!(
            "Refusing `{name}` outside a trusted installation directory"
        ));
    }
    Ok(binary)
}

impl Launcher {
    pub(super) fn discover() -> Result<Self, String> {
        if !cfg!(target_os = "linux") {
            return Err("Grok Build isolation requires Linux and Bubblewrap".into());
        }
        let bwrap = trusted_binary("bwrap")?;
        let grok = trusted_binary("grok")?;
        if std::env::var_os("GROK_AUTH_PATH").is_some() {
            return Err("Grok Build isolation requires the standard login in GROK_HOME; unset GROK_AUTH_PATH and run `grok login`".into());
        }
        let home = std::env::var_os("GROK_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|h| h.join(".grok")))
            .filter(|dir| dir.is_absolute())
            .ok_or("No absolute Grok home available")?;
        if !home
            .join("auth.json")
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file())
        {
            return Err("Sign in with `grok login` before using Grok Build".into());
        }
        Ok(Self { bwrap, grok, home })
    }

    fn command(&self, config_dir: &Path, with_prompt: bool) -> Result<Command, String> {
        let config = config_dir.join("config.toml");
        let policy = config_dir.join("sandbox.toml");
        let profile = if Path::new("/nix/store").is_dir() {
            POLICY.to_string()
        } else {
            POLICY.replace("\"/nix/store\", ", "")
        };
        std::fs::write(&config, CONFIG)
            .and_then(|_| std::fs::write(&policy, profile))
            .map_err(|e| format!("Cannot prepare Grok Build sandbox: {e}"))?;
        let mut cmd = Command::new(&self.bwrap);
        cmd.env_clear()
            .current_dir("/")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .args([
                "--unshare-all",
                "--share-net",
                "--die-with-parent",
                "--new-session",
                "--clearenv",
            ]);
        for path in SYSTEM_PATHS {
            cmd.args(["--ro-bind-try", path, path]);
        }
        #[cfg(target_os = "linux")]
        sandbox_user(&mut cmd, config_dir)
            .map_err(|e| format!("Cannot prepare Grok Build sandbox identity: {e}"))?;
        if Path::new(NIX_LD).is_file() {
            cmd.args([
                "--ro-bind",
                NIX_LD_LIB,
                NIX_LD_LIB,
                "--setenv",
                "NIX_LD",
                NIX_LD,
                "--setenv",
                "NIX_LD_LIBRARY_PATH",
                NIX_LD_LIB,
            ]);
        }
        cmd.args([
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--dir",
            "/work",
            "--chdir",
            "/work",
            "--dir",
            "/home/lh/.grok",
            "--setenv",
            "HOME",
            "/home/lh",
            "--setenv",
            "GROK_HOME",
            "/home/lh/.grok",
            "--setenv",
            "GROK_DISABLE_API_KEY_AUTH",
            "1",
            "--setenv",
            "NO_OPEN_BROWSER",
            "1",
            "--setenv",
            "TERM",
            "dumb",
            "--setenv",
            "PATH",
            "/opt/lazyhand/bin:/run/current-system/sw/bin:/usr/bin:/bin",
            "--ro-bind",
        ])
        .arg(&self.bwrap)
        .arg("/opt/lazyhand/bin/bwrap")
        .arg("--ro-bind")
        .arg(config)
        .arg("/home/lh/.grok/config.toml")
        .arg("--ro-bind")
        .arg(policy)
        .arg("/home/lh/.grok/sandbox.toml")
        .arg("--ro-bind")
        .arg(self.home.join("auth.json"))
        .arg("/home/lh/.grok/auth.json");
        for name in [
            "requirements.toml",
            "managed_config.toml",
            "managed_config.sig.json",
            "team_hooks.json",
            "team_hooks.sig.json",
        ] {
            cmd.arg("--ro-bind-try")
                .arg(self.home.join(name))
                .arg(format!("/home/lh/.grok/{name}"));
        }
        let executable = if self.grok.starts_with("/nix/store") || self.grok.starts_with("/usr") {
            self.grok.as_path()
        } else {
            cmd.arg("--ro-bind")
                .arg(&self.grok)
                .arg("/opt/lazyhand/bin/grok");
            Path::new("/opt/lazyhand/bin/grok")
        };
        if with_prompt {
            cmd.args(["--ro-bind-data", "0", PROMPT_FILE]);
        }
        cmd.arg("--")
            .arg(executable)
            .args(["--no-auto-update", "--sandbox", "lazyhand"]);
        Ok(cmd)
    }

    pub(super) async fn check_login(&self) -> Result<(), String> {
        let config = tempfile::tempdir().map_err(|e| e.to_string())?;
        let mut cmd = self.command(config.path(), false)?;
        let out = tokio::time::timeout(Duration::from_secs(10), cmd.arg("whoami").output())
            .await
            .map_err(|_| "Grok Build login check timed out")?
            .map_err(|e| format!("Cannot start Grok Build sandbox: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
        if !out.status.success()
            || text.trim().is_empty()
            || text.contains("not logged in")
            || text.contains("not signed in")
            || text.contains("not authenticated")
            || text.contains("api key")
        {
            return Err("Cannot verify Grok Build subscription login. Check Bubblewrap and run `grok login` outside Lazyhand.".into());
        }
        Ok(())
    }

    pub(super) async fn run(
        &self,
        model: &str,
        effort: Option<&str>,
        prompt: String,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<stream::Reply, String> {
        let config = tempfile::tempdir().map_err(|e| e.to_string())?;
        let mut cmd = self.command(config.path(), true)?;
        cmd.args([
            "--model",
            model,
            "--output-format",
            "streaming-messages-json",
            "--include-partial-messages",
            "--no-subagents",
            "--no-plan",
            "--no-memory",
            "--disable-web-search",
            "--max-turns",
            "1",
            "--permission-mode",
            "dontAsk",
            "--tools",
            "todo_write",
            "--disallowed-tools",
            "todo_write,CallMcpTool,GetMcpTools,FetchMcpResource,ListMcpResources",
            "--deny",
            "Bash(*)",
            "--deny",
            "Read(*)",
            "--deny",
            "Write(*)",
            "--deny",
            "Edit(*)",
        ]);
        if let Some(effort) = effort {
            cmd.args(["--reasoning-effort", effort]);
        }
        let mut child = cmd
            .args(["--prompt-file", PROMPT_FILE])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Cannot start Grok Build sandbox: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("Missing Grok Build input")?;
        let stdout = child.stdout.take().ok_or("Missing Grok Build output")?;
        let stderr = child
            .stderr
            .take()
            .ok_or("Missing Grok Build diagnostics")?;
        let turn = async {
            let send = async move {
                let sent = stdin.write_all(prompt.as_bytes()).await.is_ok();
                drop(stdin);
                Ok::<_, String>(sent)
            };
            let (sent, reply, hint) = tokio::try_join!(
                send,
                stream::read(stdout, model, effort, progress),
                diagnostics(stderr)
            )?;
            let status = child.wait().await.map_err(|e| e.to_string())?;
            if let Some(reply) = reply
                && status.success()
                && sent
            {
                return Ok(reply);
            }
            let fallback = if sent {
                "No complete model response was received."
            } else {
                "The sandbox could not receive the prompt."
            };
            Err(format!(
                "Grok Build exited with {status}. {}",
                hint.unwrap_or(fallback)
            ))
        };
        tokio::time::timeout(Duration::from_secs(180), turn)
            .await
            .map_err(|_| "Grok Build timed out".to_string())?
    }
}

async fn diagnostics(mut stderr: impl AsyncRead + Unpin) -> Result<Option<&'static str>, String> {
    let mut tail = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stderr
            .read(&mut buf)
            .await
            .map_err(|_| "Cannot read Grok Build diagnostics")?;
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&buf[..n]);
        tail.drain(..tail.len().saturating_sub(8192));
    }
    Ok(stream::failure_hint(&String::from_utf8_lossy(&tail)))
}
