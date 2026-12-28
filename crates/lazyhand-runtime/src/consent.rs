use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lazyhand_format::{
    EffectiveConfig, GrantSpec, WorkflowPackage, grant_is_covered, load_effective_config,
    workflow_hash,
};
use lazyhand_policy::{
    InputKind, InputSpec, InputStatus, InteractionChannel, InteractionPayload, InteractionRequest,
    InteractionResponse, await_prompt,
};
use lazyhand_providers::UserConfig;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::engine::ExecutionContext;

const STORE_FILE: &str = "personal-approvals.json";
const CONSENT_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
pub struct ProjectConsent {
    source: PathBuf,
    target: PathBuf,
    fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Store {
    version: u32,
    #[serde(default)]
    host: Vec<HostRecord>,
    #[serde(default)]
    grants: Vec<GrantRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HostRecord {
    id: String,
    source: String,
    target: String,
    fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GrantRecord {
    id: String,
    source: String,
    target: String,
    fingerprint: String,
    workflow: String,
    workflow_root: String,
    #[serde(default)]
    revision: String,
    grant: GrantSpec,
}

#[derive(Debug, Clone, Serialize)]
pub struct PersonalApproval {
    pub id: String,
    pub source: String,
    pub target: String,
    pub workflow: String,
    pub kind: String,
    pub summary: String,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            version: 1,
            host: Vec::new(),
            grants: Vec::new(),
        }
    }
}

impl ProjectConsent {
    pub async fn authorize(
        pkg: &WorkflowPackage,
        ctx: &ExecutionContext,
        effective: &EffectiveConfig,
        override_provider: Option<&str>,
        terminal: Option<Arc<dyn InteractionChannel>>,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<ProjectConsent>>, String> {
        if !ctx.restricted && !ctx.authoring {
            return Ok(None);
        }
        let Some(channel) = terminal else {
            return Ok(None);
        };
        if !trusted_channel(channel.as_ref()) {
            return Err("project consent requires a trusted terminal or TUI channel".into());
        }
        let consent = Self::bind(pkg, ctx, effective, override_provider)?;
        if consent.host_remembered() {
            return Ok(Some(Arc::new(consent)));
        }
        let mut summary = project_access_summary(pkg, ctx);
        if let Some(alias) = override_provider {
            summary.push_str(&format!("\nDefault override: {alias}"));
        }
        let (config, _) = UserConfig::load_with_defaults(Some(pkg.root.as_std_path()))?;
        for (alias, def) in &config.providers {
            if effective.providers.allow.is_empty() || effective.providers.allow.contains(alias) {
                let endpoint = def
                    .base_url
                    .as_deref()
                    .and_then(lazyhand_providers::extract_host_from_url);
                summary.push_str(&format!(
                    "\n{alias}: {} / {}",
                    def.model.as_deref().unwrap_or("provider default"),
                    endpoint.as_deref().unwrap_or(def.kind.as_str())
                ));
            }
        }
        let prompt = format!(
            "Allow this workflow to run on the selected project?\n{summary}\n[cancel] / [once] / [remember]"
        );
        let request = InteractionRequest::new(
            "consent",
            InteractionPayload::UserInput {
                prompt,
                input: InputSpec {
                    kind: InputKind::Choice,
                    options: vec!["cancel".into(), "once".into(), "remember".into()],
                    default: Some(Value::String("cancel".into())),
                    fallback_default: true,
                    secret: false,
                },
            },
            CONSENT_TIMEOUT,
        );
        let response = await_prompt(channel.as_ref(), request, CONSENT_TIMEOUT, Some(cancel)).await;
        match response {
            InteractionResponse::UserInput {
                status: InputStatus::Answered,
                value,
                ..
            } => match value.as_str() {
                Some("once") => Ok(Some(Arc::new(consent))),
                Some("remember") => {
                    consent.remember_host()?;
                    Ok(Some(Arc::new(consent)))
                }
                _ => Err("project consent cancelled".into()),
            },
            _ => Err("project consent cancelled".into()),
        }
    }

    pub(crate) fn personal_grants(
        &self,
        pkg: &WorkflowPackage,
        effective: &EffectiveConfig,
    ) -> Vec<GrantSpec> {
        let Ok(store) = load_store() else {
            return Vec::new();
        };
        let source = path_key(&self.source);
        let target = path_key(&self.target);
        let workflow_root = path_key(pkg.root.as_std_path());
        let Ok(revision) = source_revision(pkg) else {
            return Vec::new();
        };
        store
            .grants
            .into_iter()
            .filter(|record| {
                record.source == source
                    && record.target == target
                    && record.fingerprint == self.fingerprint
                    && record.workflow_root == workflow_root
                    && record.revision == revision
                    && grant_allowed(&record.grant, effective)
            })
            .map(|record| record.grant)
            .collect()
    }

    pub(crate) fn matches_run(
        &self,
        pkg: &WorkflowPackage,
        ctx: &ExecutionContext,
        effective: &EffectiveConfig,
        override_provider: Option<&str>,
    ) -> Result<bool, String> {
        let current = Self::bind(pkg, ctx, effective, override_provider)?;
        Ok(current.fingerprint == self.fingerprint)
    }

    pub(crate) fn persist_grant(
        &self,
        grant: &GrantSpec,
        workflow: &str,
        workflow_root: &Path,
    ) -> Result<(), String> {
        let mut store = load_store()?;
        let root = camino::Utf8Path::from_path(workflow_root)
            .ok_or_else(|| "personal grant source path must be UTF-8".to_string())?;
        let pkg = WorkflowPackage::load(root).map_err(|err| err.to_string())?;
        let revision = source_revision(&pkg)?;
        let record = GrantRecord {
            id: record_id(&[
                &path_key(&self.source),
                &path_key(&self.target),
                &self.fingerprint,
                &path_key(workflow_root),
                &revision,
                &serde_json::to_string(grant).unwrap_or_default(),
            ]),
            source: path_key(&self.source),
            target: path_key(&self.target),
            fingerprint: self.fingerprint.clone(),
            workflow: workflow.to_string(),
            workflow_root: path_key(workflow_root),
            revision,
            grant: grant.clone(),
        };
        if store.grants.iter().any(|existing| existing.id == record.id) {
            return Ok(());
        }
        store.grants.push(record);
        save_store(&store)
    }

    fn bind(
        pkg: &WorkflowPackage,
        ctx: &ExecutionContext,
        effective: &EffectiveConfig,
        override_provider: Option<&str>,
    ) -> Result<Self, String> {
        let source = canonical(pkg.root.as_std_path())?;
        let target = canonical(&ctx.run_dir)?;
        Ok(Self {
            fingerprint: fingerprint(pkg, ctx, effective, override_provider, &source, &target)?,
            source,
            target,
        })
    }

    fn host_remembered(&self) -> bool {
        let Ok(store) = load_store() else {
            return false;
        };
        let source = path_key(&self.source);
        let target = path_key(&self.target);
        store.host.iter().any(|record| {
            record.source == source
                && record.target == target
                && record.fingerprint == self.fingerprint
        })
    }

    fn remember_host(&self) -> Result<(), String> {
        let mut store = load_store()?;
        let record = HostRecord {
            id: record_id(&[
                "host",
                &path_key(&self.source),
                &path_key(&self.target),
                &self.fingerprint,
            ]),
            source: path_key(&self.source),
            target: path_key(&self.target),
            fingerprint: self.fingerprint.clone(),
        };
        if store.host.iter().any(|existing| existing.id == record.id) {
            return Ok(());
        }
        store.host.push(record);
        save_store(&store)
    }
}

pub fn project_access_summary(pkg: &WorkflowPackage, ctx: &ExecutionContext) -> String {
    let mut lines = vec![
        format!("source: {}", pkg.root),
        format!("target: {}", ctx.run_dir.display()),
        format!("restricted: {}", ctx.restricted),
        format!("authoring: {}", ctx.authoring),
    ];
    if ctx.authoring {
        lines.push("Authoring: direct fs.write, shell.run and workflow.run are blocked. Only approved drafts can be written.".into());
    }
    if !pkg.manifest.grants.is_empty() {
        lines.push("grants:".into());
        for grant in &pkg.manifest.grants {
            lines.push(format!("  {}", lazyhand_format::format_grant(grant)));
        }
    }
    let limits = &pkg.manifest.limits;
    if !limits.folders.read.is_empty() || !limits.folders.write.is_empty() {
        lines.push(format!(
            "folders: read={:?} write={:?}",
            limits.folders.read, limits.folders.write
        ));
    }
    if !limits.hosts.is_empty() {
        lines.push(format!("hosts: {:?}", limits.hosts));
    }
    if let Some(provider) = pkg
        .manifest
        .providers
        .default
        .as_deref()
        .or(ctx.roles.get("default").map(String::as_str))
    {
        lines.push(format!("provider: {provider}"));
    }
    if !pkg.manifest.providers.allow.is_empty() {
        lines.push(format!(
            "provider allowlist: {:?}",
            pkg.manifest.providers.allow
        ));
    }
    for rule in &pkg.manifest.approvals.rules {
        lines.push(format!(
            "{:?} {}: {:?}",
            rule.effect, rule.action, rule.when
        ));
    }
    for (channel, spec) in &pkg.manifest.approvals.channels {
        lines.push(format!("channel {channel}: {:?}", spec.channel_type));
    }
    if !pkg.manifest.secrets.is_empty() {
        lines.push(format!(
            "secret references: {:?}",
            pkg.manifest.secrets.keys().collect::<Vec<_>>()
        ));
    }
    if !pkg.manifest.mcp.is_empty() {
        lines.push(format!("MCP: {:?}", pkg.manifest.mcp));
    }
    if ctx.restricted {
        lines.push(
            "Programs: Linux sandbox, no subprocess network. CLI providers and stdio MCP disabled."
                .into(),
        );
    }
    if let Some(existing) = &ctx.existing_workflow {
        lines.push(format!(
            "Share workflow source with the authoring provider: {}",
            existing["name"]
        ));
    }
    if !ctx.roles.is_empty() {
        lines.push(format!("roles: {:?}", ctx.roles));
    }
    lines.join("\n")
}

pub fn list_personal_approvals() -> Result<Vec<PersonalApproval>, String> {
    let store = load_store()?;
    let mut out = Vec::new();
    for record in store.host {
        out.push(PersonalApproval {
            id: record.id,
            source: record.source,
            target: record.target,
            workflow: String::new(),
            kind: "host".into(),
            summary: "remembered project consent".into(),
        });
    }
    for record in store.grants {
        out.push(PersonalApproval {
            id: record.id,
            source: record.source,
            target: record.target,
            workflow: record.workflow,
            kind: "grant".into(),
            summary: lazyhand_format::format_grant(&record.grant),
        });
    }
    Ok(out)
}

pub fn revoke_personal_approval(id: &str) -> Result<bool, String> {
    let mut store = load_store()?;
    let before = store.host.len() + store.grants.len();
    store.host.retain(|record| record.id != id);
    store.grants.retain(|record| record.id != id);
    let removed = store.host.len() + store.grants.len() != before;
    if removed {
        save_store(&store)?;
    }
    Ok(removed)
}

fn trusted_channel(channel: &dyn InteractionChannel) -> bool {
    channel.records_answer() && (channel.is_terminal() || channel.id() == "tui")
}

fn grant_allowed(grant: &GrantSpec, effective: &EffectiveConfig) -> bool {
    effective
        .grants
        .iter()
        .any(|base| grant_is_covered(grant, base))
        || effective.approvals.rules.iter().any(|rule| {
            rule.action == grant.action
                && matches!(rule.effect, lazyhand_format::RuleEffect::Ask)
                && grant_is_covered(
                    grant,
                    &GrantSpec {
                        id: None,
                        action: rule.action,
                        when: rule.when.clone(),
                        duration: grant.duration,
                        max_uses: grant.max_uses,
                    },
                )
        })
}

fn fingerprint(
    pkg: &WorkflowPackage,
    ctx: &ExecutionContext,
    effective: &EffectiveConfig,
    override_provider: Option<&str>,
    source: &Path,
    target: &Path,
) -> Result<String, String> {
    let mut blob = String::new();
    blob.push_str(&path_key(source));
    blob.push('\n');
    blob.push_str(&path_key(target));
    blob.push('\n');
    blob.push_str(&source_revision(pkg)?);
    blob.push('\n');
    blob.push_str(&serde_json::to_string(&effective.grants).unwrap_or_default());
    blob.push('\n');
    blob.push_str(&serde_json::to_string(&effective.limits).unwrap_or_default());
    blob.push('\n');
    blob.push_str(&serde_json::to_string(&effective.approvals).unwrap_or_default());
    blob.push('\n');
    blob.push_str(&serde_json::to_string(&effective.providers).unwrap_or_default());
    blob.push('\n');
    blob.push_str(&serde_json::to_string(&effective.mcp).unwrap_or_default());
    blob.push('\n');
    blob.push_str(override_provider.unwrap_or(""));
    blob.push('\n');
    blob.push_str(&provider_bindings(pkg.root.as_std_path())?);
    blob.push('\n');
    blob.push_str(&settings_bindings(pkg.root.as_std_path())?);
    for channel in effective.approvals.channels.values() {
        if let Some(path) = &channel.script {
            let data = fs::read_to_string(pkg.root.join(path))
                .map_err(|err| format!("reading approval script: {err}"))?;
            blob.push_str(&workflow_hash(&data, path));
        }
    }
    let lock = pkg.root.join(lazyhand_mcp::LOCK_FILE);
    if lock.is_file() {
        let data = fs::read_to_string(lock).map_err(|err| format!("reading MCP lock: {err}"))?;
        blob.push_str(&workflow_hash(&data, "mcp.lock"));
    }
    blob.push('\n');
    blob.push_str(&ctx.provider_inventory.to_string());
    blob.push('\n');
    blob.push_str(&serde_json::to_string(&ctx.roles).unwrap_or_default());
    blob.push('\n');
    blob.push_str(if ctx.restricted { "restricted" } else { "open" });
    blob.push('\n');
    blob.push_str(if ctx.authoring { "authoring" } else { "run" });
    if let Some(existing) = &ctx.existing_workflow {
        blob.push_str(&workflow_hash(&existing.to_string(), "revision"));
    }
    Ok(workflow_hash(&blob, ""))
}

fn source_revision(pkg: &WorkflowPackage) -> Result<String, String> {
    let manifest = fs::read_to_string(pkg.root.join("manifest.yaml"))
        .map_err(|err| format!("failed to read manifest: {err}"))?;
    let mut parts = vec![workflow_hash(&pkg.lua_source.text, &manifest)];
    for path in &pkg.overlay_paths {
        let text = fs::read_to_string(path).map_err(|err| format!("read overlay {path}: {err}"))?;
        parts.push(workflow_hash(&text, path.as_str()));
    }
    for prompt in pkg.prompts.values() {
        parts.push(prompt.hash.clone());
    }
    for path in pkg.required_lua_files() {
        let text = fs::read_to_string(&path).map_err(|err| format!("read module {path}: {err}"))?;
        parts.push(workflow_hash(&text, path.as_str()));
    }
    Ok(workflow_hash(&parts.join("\n"), ""))
}

fn provider_bindings(root: &Path) -> Result<String, String> {
    let (config, _) = UserConfig::load_with_defaults(Some(root))?;
    let mut rows = Vec::new();
    for (alias, def) in &config.providers {
        rows.push(json!({
            "alias": alias,
            "kind": def.kind,
            "base_url": def.base_url,
            "model": def.model,
            "command": def.command,
        }));
    }
    Ok(json!({
        "default": config.defaults.provider,
        "providers": rows,
    })
    .to_string())
}

fn settings_bindings(root: &Path) -> Result<String, String> {
    let workspace = lazyhand_format::Workspace::discover(root);
    let settings = load_effective_config(workspace.as_ref().map(|ws| ws.root.as_std_path()))?;
    let mut bindings = String::new();
    for table in ["providers", "mcp", "secrets", "approvals", "security"] {
        if let Some(value) = settings.raw.get(table) {
            bindings.push_str(&workflow_hash(&value.to_string(), table));
        }
    }
    if let Some(lazyhand_format::ApprovalChannelSetting::Script(path)) = settings.approvals.channel
    {
        let path = if let Some(ws) = workspace {
            ws.root.join(path).into_std_path_buf()
        } else {
            root.join(path)
        };
        let data =
            fs::read_to_string(&path).map_err(|err| format!("reading approval script: {err}"))?;
        bindings.push_str(&workflow_hash(&data, "approval"));
    }
    Ok(bindings)
}

fn store_path() -> Result<PathBuf, String> {
    let dir = lazyhand_secrets::state_dir()
        .ok_or_else(|| "state directory is unavailable".to_string())?;
    Ok(dir.join(STORE_FILE))
}

fn load_store() -> Result<Store, String> {
    let path = store_path()?;
    if !path.is_file() {
        return Ok(Store::default());
    }
    let text =
        fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
    serde_json::from_str(&text).map_err(|err| format!("invalid {}: {err}", path.display()))
}

fn save_store(store: &Store) -> Result<(), String> {
    let path = store_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
        restrict_dir(parent)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let body = serde_json::to_vec_pretty(store).map_err(|err| err.to_string())?;
    {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)
            .map_err(|err| format!("write {}: {err}", tmp.display()))?;
        restrict_file(&tmp)?;
        file.write_all(&body)
            .map_err(|err| format!("write {}: {err}", tmp.display()))?;
        file.sync_all()
            .map_err(|err| format!("sync {}: {err}", tmp.display()))?;
    }
    fs::rename(&tmp, &path).map_err(|err| format!("replace {}: {err}", path.display()))?;
    restrict_file(&path)?;
    Ok(())
}

fn restrict_dir(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|err| format!("chmod {}: {err}", path.display()))?;
    }
    let _ = path;
    Ok(())
}

fn restrict_file(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|err| format!("chmod {}: {err}", path.display()))?;
    }
    let _ = path;
    Ok(())
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    dunce::canonicalize(path).map_err(|err| format!("cannot resolve {}: {err}", path.display()))
}

fn path_key(path: &Path) -> String {
    dunce::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

fn record_id(parts: &[&str]) -> String {
    workflow_hash(&parts.join("\n"), "")
}
