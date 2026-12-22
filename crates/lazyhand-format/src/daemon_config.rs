use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::manifest::DurationSpec;
use crate::workspace::{ApprovalChannelSetting, ApprovalsConfig};

pub const DEFAULT_BIND: &str = "127.0.0.1:7420";
pub const DEFAULT_MAX_CONCURRENT_RUNS: u32 = 4;
pub const DEFAULT_EVENT_RETENTION_RUNS: u32 = 100;

fn default_bind() -> String {
    DEFAULT_BIND.to_string()
}

fn default_max_concurrent_runs() -> u32 {
    DEFAULT_MAX_CONCURRENT_RUNS
}

fn default_shutdown_drain() -> DurationSpec {
    DurationSpec(Duration::from_secs(30))
}

fn default_event_retention_runs() -> u32 {
    DEFAULT_EVENT_RETENTION_RUNS
}

/// One workflow root in `[daemon].roots`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonRootConfig {
    pub id: String,
    pub path: String,
}

/// `[daemon.auth.bearer]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonBearerConfig {
    /// Environment or stored secret name. Resolved through `lazyhand-secrets`.
    pub token_secret: String,
}

/// `[daemon.auth]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DaemonAuthConfig {
    /// Ordered authenticator method names. The built-in method is `bearer`.
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default)]
    pub bearer: Option<DaemonBearerConfig>,
}

/// `[daemon]` in `lazyhand.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default)]
    pub state_dir: Option<String>,
    /// `None` means the directory containing `lazyhand.toml` is the only root.
    #[serde(default)]
    pub roots: Option<Vec<DaemonRootConfig>>,
    #[serde(default = "default_max_concurrent_runs")]
    pub max_concurrent_runs: u32,
    #[serde(default = "default_shutdown_drain")]
    pub shutdown_drain: DurationSpec,
    #[serde(default = "default_event_retention_runs")]
    pub event_retention_runs: u32,
    #[serde(default)]
    pub auth: DaemonAuthConfig,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            state_dir: None,
            roots: None,
            max_concurrent_runs: default_max_concurrent_runs(),
            shutdown_drain: default_shutdown_drain(),
            event_retention_runs: default_event_retention_runs(),
            auth: DaemonAuthConfig::default(),
        }
    }
}

#[derive(Debug, Deserialize, Default)]
struct DaemonFile {
    #[serde(default)]
    approvals: Option<ApprovalsConfig>,
    #[serde(default)]
    daemon: Option<DaemonConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedDaemonFile {
    pub path: PathBuf,
    pub directory: PathBuf,
    pub config: DaemonConfig,
    pub approvals: ApprovalsConfig,
}

pub fn load_daemon_file(path: &Path) -> Result<LoadedDaemonFile, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    let parsed: DaemonFile = toml::from_str(&text)
        .map_err(|err| format!("invalid TOML in {}: {err}", path.display()))?;
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    Ok(LoadedDaemonFile {
        path: path.to_path_buf(),
        directory,
        config: parsed.daemon.unwrap_or_default(),
        approvals: parsed.approvals.unwrap_or_default(),
    })
}

/// Startup warning when daemon mode would wait on a terminal that is not attached.
pub fn headless_approval_warning(approvals: &ApprovalsConfig) -> Option<String> {
    if approvals.telegram.enabled {
        return None;
    }
    match approvals.channel {
        Some(ApprovalChannelSetting::Terminal) => Some(
            "warning: daemon is headless and [approvals].channel is \"terminal\" with no remote approval channel configured. Prompts wait on POST /v1/approvals/{request_id} until they time out. Set [approvals].channel to \"deny\" or a script for unattended runs, or configure a remote channel such as Telegram when one is available.".to_string(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Workspace;
    use camino::Utf8PathBuf;

    #[test]
    fn daemon_section_is_additive_and_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("lazyhand.toml");
        std::fs::write(
            &path,
            r#"
[workspace]
workflows = ["*"]

[approvals]
channel = "terminal"

[daemon]
bind = "127.0.0.1:7420"
roots = [{ id = "local", path = "." }]
max_concurrent_runs = 4
shutdown_drain = "30s"
event_retention_runs = 100

[daemon.auth]
methods = ["bearer"]

[daemon.auth.bearer]
token_secret = "LAZYHAND_DAEMON_TOKEN"
"#,
        )
        .unwrap();

        let loaded = load_daemon_file(&path).unwrap();
        assert_eq!(loaded.config.bind, "127.0.0.1:7420");
        assert_eq!(loaded.config.max_concurrent_runs, 4);
        assert_eq!(loaded.config.shutdown_drain.0, Duration::from_secs(30));
        assert_eq!(loaded.config.event_retention_runs, 100);
        assert_eq!(loaded.config.auth.methods, vec!["bearer".to_string()]);
        assert_eq!(
            loaded.config.auth.bearer.unwrap().token_secret,
            "LAZYHAND_DAEMON_TOKEN"
        );
        let roots = loaded.config.roots.unwrap();
        assert_eq!(roots[0].id, "local");
        assert_eq!(roots[0].path, ".");
        assert!(headless_approval_warning(&loaded.approvals).is_some());

        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let ws = Workspace::at(&root);
        assert_eq!(
            ws.approvals().unwrap().channel,
            Some(ApprovalChannelSetting::Terminal)
        );
        assert_eq!(ws.member_patterns().unwrap(), vec!["*".to_string()]);
    }

    #[test]
    fn omitted_daemon_section_uses_defaults_and_deny_is_quiet() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("lazyhand.toml");
        std::fs::write(&path, "[approvals]\nchannel = \"deny\"\n").unwrap();
        let loaded = load_daemon_file(&path).unwrap();
        assert_eq!(loaded.config, DaemonConfig::default());
        assert!(headless_approval_warning(&loaded.approvals).is_none());

        std::fs::write(&path, "").unwrap();
        let loaded = load_daemon_file(&path).unwrap();
        assert!(headless_approval_warning(&loaded.approvals).is_none());
        assert!(loaded.config.roots.is_none());
    }

    #[test]
    fn unknown_daemon_fields_are_rejected() {
        let cases = [
            "[daemon]\nbogus = 1\n",
            "[daemon.auth]\nmethods = [\"bearer\"]\nnope = 2\n",
            "[daemon.auth.bearer]\ntoken_secret = \"TOKEN\"\nextra = true\n",
            "[daemon]\nroots = [{ id = \"local\", path = \".\", extra = 1 }]\n",
        ];
        for toml in cases {
            let err = toml::from_str::<super::DaemonFile>(toml).unwrap_err();
            let message = err.to_string();
            assert!(message.contains("unknown field"), "{toml}\n{message}");
        }

        let ok = toml::from_str::<super::DaemonFile>(
            "[workspace]\nworkflows = [\".\"]\n\n[daemon]\nbind = \"127.0.0.1:1\"\n",
        );
        assert!(ok.is_ok(), "{ok:?}");
    }
}
