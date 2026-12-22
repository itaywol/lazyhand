use std::collections::BTreeMap;
use std::time::Duration;

pub const DEFAULT_OP_BIN: &str = "op";
pub const DEFAULT_OP_FIELD: &str = "credential";
pub const DEFAULT_OP_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_OP_CACHE_TTL: Duration = Duration::from_secs(5 * 60);

/// Settings for the `op` CLI. Secret values are never stored here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnePasswordProviderConfig {
    pub vault: Option<String>,
    pub account: Option<String>,
    pub field: String,
    pub op_bin: String,
    pub timeout: Duration,
    pub cache_ttl: Duration,
    pub refs: BTreeMap<String, String>,
}

impl Default for OnePasswordProviderConfig {
    fn default() -> Self {
        Self {
            vault: None,
            account: None,
            field: DEFAULT_OP_FIELD.to_string(),
            op_bin: DEFAULT_OP_BIN.to_string(),
            timeout: DEFAULT_OP_TIMEOUT,
            cache_ttl: DEFAULT_OP_CACHE_TTL,
            refs: BTreeMap::new(),
        }
    }
}

/// `lazyhand providers doctor` status for the 1Password backend. No secret values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnePasswordDiagnostic {
    pub compiled: bool,
    pub binary_found: bool,
    pub binary: String,
    pub service_account_configured: bool,
    pub whoami_ok: bool,
    pub ref_count: usize,
    pub detail: String,
}

impl OnePasswordDiagnostic {
    pub fn ok(&self) -> bool {
        self.compiled && self.binary_found && (self.service_account_configured || self.whoami_ok)
    }

    pub fn lines(&self) -> Vec<String> {
        let status = if self.ok() { "OK" } else { "UNAVAILABLE" };
        let auth = if !self.compiled || !self.binary_found {
            "not checked".to_string()
        } else {
            match (self.service_account_configured, self.whoami_ok) {
                (true, true) => "service account token is set; op whoami succeeded".to_string(),
                (true, false) => "service account token is set; op whoami failed".to_string(),
                (false, true) => "op whoami succeeded".to_string(),
                (false, false) => "not signed in".to_string(),
            }
        };
        vec![
            format!("[secrets.onepassword] {status}"),
            format!("  binary:  {}", self.binary),
            format!("  auth:    {auth}"),
            format!("  refs:    {}", self.ref_count),
            format!("  detail:  {}", self.detail),
        ]
    }
}

pub async fn diagnose_onepassword(cfg: &OnePasswordProviderConfig) -> OnePasswordDiagnostic {
    #[cfg(feature = "onepassword")]
    {
        diagnose_enabled(cfg).await
    }
    #[cfg(not(feature = "onepassword"))]
    {
        OnePasswordDiagnostic {
            compiled: false,
            binary_found: false,
            binary: "not checked".to_string(),
            service_account_configured: false,
            whoami_ok: false,
            ref_count: cfg.refs.len(),
            detail: "1password support is not compiled into this build".to_string(),
        }
    }
}

#[cfg(feature = "onepassword")]
mod command {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use tokio::io::{AsyncRead, AsyncReadExt};
    use tokio::process::Command;
    use zeroize::Zeroize;

    use super::{
        DEFAULT_OP_BIN, DEFAULT_OP_FIELD, OnePasswordDiagnostic, OnePasswordProviderConfig,
    };
    use crate::provider::SecretProvider;
    use crate::secret::{Secret, SecretError, SecretName};

    pub struct OnePasswordSecretProvider {
        config: OnePasswordProviderConfig,
    }

    impl OnePasswordSecretProvider {
        pub fn new(config: OnePasswordProviderConfig) -> Self {
            Self { config }
        }

        fn program(&self) -> &str {
            let bin = self.config.op_bin.trim();
            if bin.is_empty() { DEFAULT_OP_BIN } else { bin }
        }

        fn field(&self) -> &str {
            let field = self.config.field.trim();
            if field.is_empty() {
                DEFAULT_OP_FIELD
            } else {
                field
            }
        }
    }

    #[async_trait]
    impl SecretProvider for OnePasswordSecretProvider {
        fn id(&self) -> &str {
            "1password"
        }

        async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError> {
            match reference_for(&self.config, self.field(), name) {
                MappedRef::None => Err(not_found(name)),
                MappedRef::Invalid => Err(SecretError::Provider {
                    provider: self.id().to_string(),
                    name: name.0.clone(),
                    message: "configured reference must be an op:// URI".to_string(),
                }),
                MappedRef::Ready(reference) => self.read_cached(name, &reference).await,
            }
        }

        async fn is_present(&self, name: &SecretName) -> bool {
            match reference_for(&self.config, self.field(), name) {
                MappedRef::Ready(reference) => {
                    if cache_get(&cache_key(&self.config, &reference)).is_some() {
                        return true;
                    }
                    self.read_cached(name, &reference).await.is_ok()
                }
                MappedRef::None | MappedRef::Invalid => false,
            }
        }
    }

    impl OnePasswordSecretProvider {
        async fn read_cached(
            &self,
            name: &SecretName,
            reference: &str,
        ) -> Result<Secret, SecretError> {
            let key = cache_key(&self.config, reference);
            if let Some(secret) = cache_get(&key) {
                return Ok(secret);
            }
            let secret = read_uncached(&self.config, self.program(), name, reference).await?;
            cache_put(key, &secret, self.config.cache_ttl);
            Ok(secret)
        }
    }

    enum MappedRef {
        None,
        Invalid,
        Ready(String),
    }

    fn reference_for(cfg: &OnePasswordProviderConfig, field: &str, name: &SecretName) -> MappedRef {
        if let Some(explicit) = cfg.refs.get(name.as_str()) {
            return if valid_op_ref(explicit) {
                MappedRef::Ready(explicit.clone())
            } else {
                MappedRef::Invalid
            };
        }
        let Some(vault) = cfg
            .vault
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        else {
            return MappedRef::None;
        };
        match template_ref(vault, name.as_str(), field) {
            Some(reference) => MappedRef::Ready(reference),
            None => MappedRef::None,
        }
    }

    fn template_ref(vault: &str, item: &str, field: &str) -> Option<String> {
        if component(vault) && component(item) && component(field) {
            Some(format!("op://{vault}/{item}/{field}"))
        } else {
            None
        }
    }

    fn component(value: &str) -> bool {
        !value.is_empty()
            && value != "."
            && value != ".."
            && !value.contains(['/', '\\', '\n', '\r', '\0'])
    }

    fn valid_op_ref(value: &str) -> bool {
        let Some(rest) = value.strip_prefix("op://") else {
            return false;
        };
        !rest.is_empty()
            && !value.contains(['\n', '\r', '\0'])
            && rest
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..")
    }

    fn not_found(name: &SecretName) -> SecretError {
        SecretError::NotFound {
            name: name.0.clone(),
            provider: "1password".to_string(),
        }
    }

    fn unavailable(name: &SecretName, message: &str) -> SecretError {
        SecretError::Unavailable {
            provider: "1password".to_string(),
            name: name.0.clone(),
            message: message.to_string(),
        }
    }

    async fn read_uncached(
        cfg: &OnePasswordProviderConfig,
        program: &str,
        name: &SecretName,
        reference: &str,
    ) -> Result<Secret, SecretError> {
        let account = match account_arg(cfg.account.as_deref()) {
            Ok(account) => account,
            Err(()) => {
                return Err(SecretError::Provider {
                    provider: "1password".to_string(),
                    name: name.0.clone(),
                    message: "configured account is invalid".to_string(),
                });
            }
        };
        if !valid_op_ref(reference) {
            return Err(SecretError::Provider {
                provider: "1password".to_string(),
                name: name.0.clone(),
                message: "configured reference must be an op:// URI".to_string(),
            });
        }
        match run_op(program, account, &["read", reference], cfg.timeout).await {
            Ok(output) => secret_from_output(name, output),
            Err(OpRunError::MissingBinary) => Err(unavailable(name, "op binary was not found")),
            Err(OpRunError::TimedOut) => Err(unavailable(name, "op CLI timed out")),
            Err(OpRunError::Spawn | OpRunError::Wait) => Err(unavailable(name, "op CLI failed")),
        }
    }

    fn account_arg(account: Option<&str>) -> Result<Option<&str>, ()> {
        match account.map(str::trim).filter(|value| !value.is_empty()) {
            None => Ok(None),
            Some(value) if valid_account(value) => Ok(Some(value)),
            Some(_) => Err(()),
        }
    }

    fn valid_account(value: &str) -> bool {
        !value.starts_with('-') && !value.contains(['\n', '\r', '\0', ' '])
    }

    fn secret_from_output(name: &SecretName, mut output: OpOutput) -> Result<Secret, SecretError> {
        let result = if output.status.success() {
            parse_stdout(name, std::mem::take(&mut output.stdout))
        } else {
            Err(classify_failure(name, &output.stderr))
        };
        output.stdout.zeroize();
        output.stderr.zeroize();
        result
    }

    fn parse_stdout(name: &SecretName, stdout: Vec<u8>) -> Result<Secret, SecretError> {
        match String::from_utf8(stdout) {
            Ok(mut text) => {
                trim_trailing_newline(&mut text);
                if text.is_empty() {
                    text.zeroize();
                    Err(not_found(name))
                } else {
                    let secret = Secret::new(text.as_str());
                    text.zeroize();
                    Ok(secret)
                }
            }
            Err(err) => {
                let mut bytes = err.into_bytes();
                bytes.zeroize();
                Err(unavailable(name, "op CLI returned invalid output"))
            }
        }
    }

    fn trim_trailing_newline(text: &mut String) {
        if text.ends_with('\n') {
            text.pop();
            if text.ends_with('\r') {
                text.pop();
            }
        }
    }

    fn classify_failure(name: &SecretName, stderr: &[u8]) -> SecretError {
        let text = String::from_utf8_lossy(stderr);
        let lower = text.to_ascii_lowercase();
        if is_unauthenticated(&lower) {
            unavailable(name, "op CLI is not signed in")
        } else if is_missing_item(&lower) {
            not_found(name)
        } else {
            unavailable(name, "op CLI failed")
        }
    }

    fn is_unauthenticated(stderr: &str) -> bool {
        const MARKERS: &[&str] = &[
            "not signed in",
            "not currently signed in",
            "sign in to",
            "unauthorized",
            "authentication",
            "session expired",
            "authorization",
        ];
        MARKERS.iter().any(|marker| stderr.contains(marker))
    }

    fn is_missing_item(stderr: &str) -> bool {
        const MARKERS: &[&str] = &[
            "not found",
            "isn't an item",
            "is not an item",
            "could not find",
            "doesn't exist",
            "does not exist",
            "no item",
            "no vault",
        ];
        MARKERS.iter().any(|marker| stderr.contains(marker))
    }

    struct OpOutput {
        status: std::process::ExitStatus,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    }

    enum OpRunError {
        MissingBinary,
        Spawn,
        TimedOut,
        Wait,
    }

    async fn run_op(
        program: &str,
        account: Option<&str>,
        args: &[&str],
        timeout: Duration,
    ) -> Result<OpOutput, OpRunError> {
        let mut command = Command::new(program);
        command.kill_on_drop(true);
        command.stdin(std::process::Stdio::null());
        command.stdout(std::process::Stdio::piped());
        command.stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        command.process_group(0);
        if let Some(account) = account {
            command.arg("--account").arg(account);
        }
        command.args(args);

        let mut child = command.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                OpRunError::MissingBinary
            } else {
                OpRunError::Spawn
            }
        })?;
        let pid = child.id();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_task = tokio::spawn(read_pipe(stdout_pipe));
        let stderr_task = tokio::spawn(read_pipe(stderr_pipe));

        let status = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(Ok(status)) => status,
            Ok(Err(_)) => {
                stdout_task.abort();
                stderr_task.abort();
                return Err(OpRunError::Wait);
            }
            Err(_) => {
                let _ = child.start_kill();
                terminate(pid);
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                stdout_task.abort();
                stderr_task.abort();
                return Err(OpRunError::TimedOut);
            }
        };
        let stdout = join_bytes(stdout_task).await;
        let stderr = join_bytes(stderr_task).await;
        Ok(OpOutput {
            status,
            stdout,
            stderr,
        })
    }

    async fn read_pipe<R>(pipe: Option<R>) -> Vec<u8>
    where
        R: AsyncRead + Unpin,
    {
        let Some(mut pipe) = pipe else {
            return Vec::new();
        };
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf).await;
        buf
    }

    async fn join_bytes(task: tokio::task::JoinHandle<Vec<u8>>) -> Vec<u8> {
        task.await.unwrap_or_default()
    }

    fn terminate(pid: Option<u32>) {
        let Some(pid) = pid else {
            return;
        };
        if pid <= 1 {
            return;
        }
        #[cfg(unix)]
        {
            // Only the child's own group, and never this process's group.
            let Some(group) = process_group(pid) else {
                return;
            };
            let own = process_group(std::process::id());
            if group <= 1 || Some(group) == own || group != pid {
                return;
            }
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &format!("-{group}")])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
        }
    }

    #[cfg(unix)]
    fn process_group(pid: u32) -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = stat.rsplit_once(')')?.1;
        let mut fields = rest.split_whitespace();
        fields.next()?;
        fields.next()?;
        fields.next()?.parse().ok()
    }

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    struct CacheKey {
        op_bin: String,
        account: String,
        reference: String,
    }

    struct CacheSlot {
        secret: Secret,
        expires_at: Instant,
    }

    fn cache() -> &'static Mutex<HashMap<CacheKey, CacheSlot>> {
        static CACHE: LazyLock<Mutex<HashMap<CacheKey, CacheSlot>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        &CACHE
    }

    fn cache_key(cfg: &OnePasswordProviderConfig, reference: &str) -> CacheKey {
        CacheKey {
            op_bin: cfg.op_bin.trim().to_string(),
            account: cfg.account.as_deref().unwrap_or("").trim().to_string(),
            reference: reference.to_string(),
        }
    }

    fn cache_get(key: &CacheKey) -> Option<Secret> {
        let mut guard = cache().lock().expect("1password cache lock poisoned");
        let expired = guard
            .get(key)
            .is_some_and(|slot| slot.expires_at <= Instant::now());
        if expired {
            guard.remove(key);
            return None;
        }
        guard.get(key).map(|slot| slot.secret.clone())
    }

    fn cache_put(key: CacheKey, secret: &Secret, ttl: Duration) {
        if ttl.is_zero() {
            return;
        }
        let mut guard = cache().lock().expect("1password cache lock poisoned");
        let now = Instant::now();
        guard.retain(|_, slot| slot.expires_at > now);
        guard.insert(
            key,
            CacheSlot {
                secret: secret.clone(),
                expires_at: now + ttl,
            },
        );
    }

    pub async fn diagnose_enabled(cfg: &OnePasswordProviderConfig) -> OnePasswordDiagnostic {
        let ref_count = cfg.refs.len();
        let service_account_configured = service_account_configured();
        let program = {
            let bin = cfg.op_bin.trim();
            if bin.is_empty() { DEFAULT_OP_BIN } else { bin }
        };
        let Some(path) = find_op(program) else {
            return OnePasswordDiagnostic {
                compiled: true,
                binary_found: false,
                binary: "not found".to_string(),
                service_account_configured,
                whoami_ok: false,
                ref_count,
                detail: format!("op binary `{}` was not found", bin_label(program)),
            };
        };
        let whoami_ok = whoami_succeeds(&path, cfg).await;
        let detail = if whoami_ok {
            "op CLI is available".to_string()
        } else if service_account_configured {
            "service account token is set; op whoami did not succeed".to_string()
        } else {
            "op CLI is not signed in".to_string()
        };
        OnePasswordDiagnostic {
            compiled: true,
            binary_found: true,
            binary: path.display().to_string(),
            service_account_configured,
            whoami_ok,
            ref_count,
            detail,
        }
    }

    async fn whoami_succeeds(program: &Path, cfg: &OnePasswordProviderConfig) -> bool {
        let account = match account_arg(cfg.account.as_deref()) {
            Ok(account) => account,
            Err(()) => return false,
        };
        let program = program.display().to_string();
        match run_op(&program, account, &["whoami"], cfg.timeout).await {
            Ok(mut output) => {
                let ok = output.status.success();
                output.stdout.zeroize();
                output.stderr.zeroize();
                ok
            }
            Err(_) => false,
        }
    }

    fn service_account_configured() -> bool {
        match std::env::var("OP_SERVICE_ACCOUNT_TOKEN") {
            Ok(mut value) => {
                let set = !value.trim().is_empty();
                value.zeroize();
                set
            }
            Err(_) => false,
        }
    }

    fn find_op(op_bin: &str) -> Option<PathBuf> {
        let path = Path::new(op_bin);
        if path.is_absolute() || path.components().count() > 1 {
            return path.is_file().then(|| path.to_path_buf());
        }
        let paths = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(op_bin);
            if candidate.is_file() {
                return Some(candidate);
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{op_bin}.exe"));
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
        None
    }

    fn bin_label(op_bin: &str) -> String {
        let trimmed = op_bin.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) || trimmed.len() > 240 {
            DEFAULT_OP_BIN.to_string()
        } else {
            trimmed.to_string()
        }
    }
}

#[cfg(feature = "onepassword")]
pub use command::OnePasswordSecretProvider;

#[cfg(feature = "onepassword")]
use command::diagnose_enabled;

#[cfg(all(test, not(feature = "onepassword")))]
mod compiled_out_tests {
    use super::*;

    #[tokio::test]
    async fn diagnose_reports_that_support_was_not_compiled() {
        let mut cfg = OnePasswordProviderConfig::default();
        cfg.refs.insert(
            "OPENAI_API_KEY".into(),
            "op://Example/OpenAI/credential".into(),
        );
        let report = diagnose_onepassword(&cfg).await;
        let text = report.lines().join("\n");
        assert!(!report.compiled);
        assert!(!report.ok());
        assert!(text.contains("not compiled"), "{text}");
        assert!(!text.contains("op://"));
        assert!(!text.contains("credential"));
    }
}

#[cfg(all(test, feature = "onepassword", unix))]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::LazyLock;
    use std::time::Duration;

    use super::*;
    use crate::file::{self, FileSecretProvider};
    use crate::provider::{ChainSecretProvider, SecretProvider};
    use crate::redactor::Redactor;
    use crate::secret::{Secret, SecretName};

    static GATE: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

    const FAKE_OP: &str = r#"#!/bin/sh
dir=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
printf '%s\n' "$$" > "$dir/pid"
printf '%s\n' "$@" > "$dir/argv"
mode=read
if [ -f "$dir/mode" ]; then
  mode=$(cat "$dir/mode")
fi
n=0
if [ -f "$dir/counter" ]; then
  n=$(cat "$dir/counter")
fi
n=$((n + 1))
printf '%s\n' "$n" > "$dir/counter"
while [ $# -gt 0 ]; do
  case "$1" in
    --account)
      shift
      [ $# -gt 0 ] && shift
      ;;
    *)
      break
      ;;
  esac
done
cmd=${1:-}
if [ $# -gt 0 ]; then
  shift
fi
if [ "$cmd" = "whoami" ]; then
  if [ "$mode" = "whoami-fail" ]; then
    printf '%s\n' "STDERR-SECRET-MARKER not signed in" >&2
    exit 1
  fi
  printf '%s\n' "Example User"
  exit 0
fi
if [ "$cmd" != "read" ]; then
  printf '%s\n' "unexpected command" >&2
  exit 2
fi
if [ "$mode" = "hang" ]; then
  exec sleep 30
fi
if [ "$mode" = "unauth" ]; then
  printf '%s\n' "STDERR-SECRET-MARKER account is not signed in" >&2
  exit 1
fi
if [ "$mode" = "leak" ]; then
  val=$(cat "$dir/value")
  printf '%s\n' "$val" >&2
  exit 1
fi
if [ "$mode" = "missing" ]; then
  printf '%s\n' "could not find item" >&2
  exit 1
fi
val=$(cat "$dir/value")
printf '%s\n' "$val"
"#;

    struct EnvGuard {
        key: &'static str,
    }

    impl EnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            // SAFETY: tests that mutate this variable hold GATE and remove it on drop.
            unsafe { std::env::set_var(key, value) };
            Self { key }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe { std::env::remove_var(self.key) };
        }
    }

    fn install_fake_op(dir: &Path, mode: &str, value: &str) -> PathBuf {
        let path = dir.join("op");
        std::fs::write(&path, FAKE_OP).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        std::fs::write(dir.join("mode"), mode).unwrap();
        std::fs::write(dir.join("value"), value).unwrap();
        path
    }

    fn config_for(op: &Path) -> OnePasswordProviderConfig {
        OnePasswordProviderConfig {
            op_bin: op.display().to_string(),
            timeout: Duration::from_secs(2),
            cache_ttl: Duration::from_secs(60),
            ..OnePasswordProviderConfig::default()
        }
    }

    fn counter(dir: &Path) -> u32 {
        std::fs::read_to_string(dir.join("counter"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0)
    }

    fn argv(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("argv")).unwrap_or_default()
    }

    fn assert_clean(text: &str, secret: &str) {
        assert!(!text.contains(secret), "{text}");
        assert!(!text.contains("STDERR-SECRET-MARKER"), "{text}");
    }

    #[tokio::test]
    async fn resolves_explicit_ref_and_redacts_the_value() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "read", "sekret-value");
        let mut cfg = config_for(&op);
        cfg.account = Some("example.1password.com".into());
        cfg.refs.insert(
            "OPENAI_API_KEY".into(),
            "op://Example/OpenAI/credential".into(),
        );
        let _token = EnvGuard::set("OP_SERVICE_ACCOUNT_TOKEN", "token-should-not-appear");
        let provider = OnePasswordSecretProvider::new(cfg);
        let name = SecretName::new("OPENAI_API_KEY");
        let secret = provider.resolve(&name).await.unwrap();
        assert_eq!(secret.expose(), "sekret-value");
        assert_eq!(format!("{secret}"), "[redacted]");
        assert!(!format!("{secret:?}").contains("sekret-value"));

        let redactor = Redactor::new();
        redactor.register_secret(&secret);
        let line = format!("Authorization: Bearer {}", secret.expose());
        assert_eq!(redactor.redact(&line), "Authorization: Bearer [redacted]");

        let args = argv(dir.path());
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            vec![
                "--account",
                "example.1password.com",
                "read",
                "op://Example/OpenAI/credential",
            ]
        );
        assert!(!args.contains("sekret-value"));
        assert!(!args.contains("token-should-not-appear"));
        assert_eq!(counter(dir.path()), 1);

        let again = provider.resolve(&name).await.unwrap();
        assert_eq!(again.expose(), "sekret-value");
        assert_eq!(counter(dir.path()), 1, "cache should skip a second op read");
    }

    #[tokio::test]
    async fn vault_template_is_used_when_no_ref_is_configured() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "read", "from-vault");
        let mut cfg = config_for(&op);
        cfg.vault = Some("Example".into());
        let provider = OnePasswordSecretProvider::new(cfg);
        let secret = provider
            .resolve(&SecretName::new("OPENAI_API_KEY"))
            .await
            .unwrap();
        assert_eq!(secret.expose(), "from-vault");
        assert!(
            argv(dir.path()).contains("op://Example/OPENAI_API_KEY/credential"),
            "{}",
            argv(dir.path())
        );
    }

    #[tokio::test]
    async fn explicit_ref_wins_over_the_vault_template() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "read", "from-ref");
        let mut cfg = config_for(&op);
        cfg.vault = Some("Other".into());
        cfg.field = "password".into();
        cfg.refs.insert(
            "OPENAI_API_KEY".into(),
            "op://Example/OpenAI/api_key".into(),
        );
        let provider = OnePasswordSecretProvider::new(cfg);
        let secret = provider
            .resolve(&SecretName::new("OPENAI_API_KEY"))
            .await
            .unwrap();
        assert_eq!(secret.expose(), "from-ref");
        let args = argv(dir.path());
        assert!(args.contains("op://Example/OpenAI/api_key"), "{args}");
        assert!(!args.contains("op://Other/"), "{args}");
    }

    #[tokio::test]
    async fn cache_is_process_wide_and_expires() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "read", "cached-value");
        let mut cfg = config_for(&op);
        cfg.cache_ttl = Duration::from_millis(200);
        cfg.refs
            .insert("TOKEN".into(), "op://Example/Token/credential".into());
        let first = OnePasswordSecretProvider::new(cfg.clone());
        let name = SecretName::new("TOKEN");
        assert_eq!(first.resolve(&name).await.unwrap().expose(), "cached-value");
        let second = OnePasswordSecretProvider::new(cfg.clone());
        assert_eq!(
            second.resolve(&name).await.unwrap().expose(),
            "cached-value"
        );
        assert_eq!(counter(dir.path()), 1);

        tokio::time::sleep(Duration::from_millis(350)).await;
        assert_eq!(
            second.resolve(&name).await.unwrap().expose(),
            "cached-value"
        );
        assert_eq!(counter(dir.path()), 2);
    }

    #[tokio::test]
    async fn separate_accounts_do_not_share_cache_entries() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "read", "account-value");
        let mut cfg = config_for(&op);
        cfg.account = Some("one.example".into());
        cfg.refs
            .insert("TOKEN".into(), "op://Example/Token/credential".into());
        let name = SecretName::new("TOKEN");
        OnePasswordSecretProvider::new(cfg.clone())
            .resolve(&name)
            .await
            .unwrap();
        cfg.account = Some("two.example".into());
        OnePasswordSecretProvider::new(cfg)
            .resolve(&name)
            .await
            .unwrap();
        assert_eq!(counter(dir.path()), 2);
    }

    #[tokio::test]
    async fn timeout_kills_hung_op_and_chain_falls_through() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "hang", "should-not-surface");
        let mut cfg = config_for(&op);
        cfg.timeout = Duration::from_millis(400);
        cfg.refs.insert(
            "OPENAI_API_KEY".into(),
            "op://Example/OpenAI/credential".into(),
        );
        let provider = OnePasswordSecretProvider::new(cfg);
        let name = SecretName::new("OPENAI_API_KEY");
        let started = std::time::Instant::now();
        let err = provider.resolve(&name).await.unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "hung op was not killed"
        );
        let shown = err.to_string();
        assert!(shown.contains("timed out"), "{shown}");
        assert_clean(&shown, "should-not-surface");
        assert_clean(&format!("{err:?}"), "should-not-surface");

        let pid: u32 = std::fs::read_to_string(dir.path().join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            !process_alive(pid),
            "op process {pid} was still running after timeout"
        );

        let creds = dir.path().join("credentials.toml");
        file::upsert(&creds, &name, &Secret::new("from-file")).unwrap();
        let chain = ChainSecretProvider::from_layers(vec![
            Box::new(provider),
            Box::new(FileSecretProvider::at(&creds)),
        ]);
        assert_eq!(chain.resolve(&name).await.unwrap().expose(), "from-file");
    }

    #[tokio::test]
    async fn missing_binary_and_unauthenticated_op_fall_through() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let creds = dir.path().join("credentials.toml");
        let name = SecretName::new("OPENAI_API_KEY");
        file::upsert(&creds, &name, &Secret::new("from-file")).unwrap();

        let mut missing = config_for(&dir.path().join("missing-op"));
        missing.refs.insert(
            "OPENAI_API_KEY".into(),
            "op://Example/OpenAI/credential".into(),
        );
        let chain = ChainSecretProvider::from_layers(vec![
            Box::new(OnePasswordSecretProvider::new(missing)),
            Box::new(FileSecretProvider::at(&creds)),
        ]);
        assert_eq!(chain.resolve(&name).await.unwrap().expose(), "from-file");
        assert_eq!(chain.locate(&name).await.as_deref(), Some("file"));

        let op = install_fake_op(dir.path(), "unauth", "from-op");
        let mut unauth = config_for(&op);
        unauth.refs.insert(
            "OPENAI_API_KEY".into(),
            "op://Example/OpenAI/credential".into(),
        );
        let err = OnePasswordSecretProvider::new(unauth.clone())
            .resolve(&name)
            .await
            .unwrap_err();
        assert_clean(&err.to_string(), "from-op");
        assert!(err.to_string().contains("not signed in"), "{err}");
        let chain = ChainSecretProvider::from_layers(vec![
            Box::new(OnePasswordSecretProvider::new(unauth)),
            Box::new(FileSecretProvider::at(&creds)),
        ]);
        assert_eq!(chain.resolve(&name).await.unwrap().expose(), "from-file");
    }

    #[tokio::test]
    async fn stderr_secret_is_not_echoed() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "leak", "super-secret-value");
        let mut cfg = config_for(&op);
        cfg.refs.insert(
            "OPENAI_API_KEY".into(),
            "op://Example/OpenAI/credential".into(),
        );
        let err = OnePasswordSecretProvider::new(cfg)
            .resolve(&SecretName::new("OPENAI_API_KEY"))
            .await
            .unwrap_err();
        assert_clean(&err.to_string(), "super-secret-value");
        assert_clean(&format!("{err:?}"), "super-secret-value");
    }

    #[tokio::test]
    async fn is_present_checks_cache_and_mapping_without_leaking() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "read", "present-secret");
        let mut cfg = config_for(&op);
        cfg.refs.insert(
            "OPENAI_API_KEY".into(),
            "op://Example/OpenAI/credential".into(),
        );
        let provider = OnePasswordSecretProvider::new(cfg);
        assert!(!provider.is_present(&SecretName::new("OTHER")).await);
        assert_eq!(counter(dir.path()), 0);

        assert!(
            provider
                .is_present(&SecretName::new("OPENAI_API_KEY"))
                .await
        );
        assert_eq!(counter(dir.path()), 1);
        assert!(
            provider
                .is_present(&SecretName::new("OPENAI_API_KEY"))
                .await
        );
        assert_eq!(
            counter(dir.path()),
            1,
            "cached presence must not read again"
        );

        let secret = provider
            .resolve(&SecretName::new("OPENAI_API_KEY"))
            .await
            .unwrap();
        assert_eq!(secret.expose(), "present-secret");
        assert_eq!(counter(dir.path()), 1);
        assert_eq!(format!("{secret}"), "[redacted]");
    }

    #[tokio::test]
    async fn invalid_ref_does_not_run_op() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "read", "nope");
        let mut cfg = config_for(&op);
        cfg.refs
            .insert("OPENAI_API_KEY".into(), "not-a-reference".into());
        let err = OnePasswordSecretProvider::new(cfg)
            .resolve(&SecretName::new("OPENAI_API_KEY"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("op://"), "{err}");
        assert_eq!(counter(dir.path()), 0);
        assert!(!format!("{err:?}").contains("nope"));
    }

    #[tokio::test]
    async fn keeps_an_internal_newline_and_strips_only_the_trailing_one() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "read", "line1\nline2");
        let mut cfg = config_for(&op);
        cfg.refs
            .insert("TOKEN".into(), "op://Example/Token/credential".into());
        let secret = OnePasswordSecretProvider::new(cfg)
            .resolve(&SecretName::new("TOKEN"))
            .await
            .unwrap();
        assert_eq!(secret.expose(), "line1\nline2");
    }

    #[tokio::test]
    async fn doctor_reports_binary_auth_and_ref_count_without_values() {
        let _gate = GATE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let op = install_fake_op(dir.path(), "whoami-fail", "doctor-secret");
        let mut cfg = config_for(&op);
        cfg.refs.insert(
            "OPENAI_API_KEY".into(),
            "op://Example/OpenAI/credential".into(),
        );
        cfg.vault = Some("Example".into());
        let _token = EnvGuard::set("OP_SERVICE_ACCOUNT_TOKEN", "doctor-token-value");
        let report = diagnose_onepassword(&cfg).await;
        let text = report.lines().join("\n");
        assert!(report.binary_found, "{text}");
        assert!(report.service_account_configured, "{text}");
        assert!(!report.whoami_ok, "{text}");
        assert_eq!(report.ref_count, 1);
        assert!(text.contains("refs:    1"), "{text}");
        assert!(text.contains("service account token is set"), "{text}");
        assert_clean(&text, "doctor-secret");
        assert_clean(&text, "doctor-token-value");
        assert!(!text.contains("op://Example"), "{text}");
        assert!(!text.contains("Example User"), "{text}");
        assert!(!text.contains("STDERR-SECRET-MARKER"), "{text}");

        drop(_token);
        let missing = OnePasswordProviderConfig {
            op_bin: dir.path().join("missing-op").display().to_string(),
            refs: cfg.refs.clone(),
            ..OnePasswordProviderConfig::default()
        };
        let report = diagnose_onepassword(&missing).await;
        let text = report.lines().join("\n");
        assert!(!report.binary_found, "{text}");
        assert!(!report.service_account_configured);
        assert!(text.contains("was not found"), "{text}");
        assert!(!text.contains("op://"), "{text}");
        assert_eq!(report.ref_count, 1);

        std::fs::write(dir.path().join("mode"), "read").unwrap();
        let mut signed_in = config_for(&op);
        signed_in.timeout = Duration::from_secs(2);
        let report = diagnose_onepassword(&signed_in).await;
        let text = report.lines().join("\n");
        assert!(report.whoami_ok, "{text}");
        assert!(report.ok(), "{text}");
        assert!(text.contains("op whoami succeeded"), "{text}");
        assert!(!text.contains("Example User"), "{text}");
    }

    fn process_alive(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}
