use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml::Value;

use crate::workspace::{ApprovalsConfig, WorkspaceConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigLayer {
    User,
    Workspace,
}

#[derive(Debug, Clone)]
pub struct EffectiveWorkspaceConfig {
    pub workspace: WorkspaceConfig,
    pub approvals: ApprovalsConfig,
    pub tui_keys: BTreeMap<String, String>,
    pub provenance: BTreeMap<String, ConfigLayer>,
    pub user_path: Option<PathBuf>,
    pub workspace_path: Option<PathBuf>,
    pub raw: Value,
}

#[derive(Debug, Default, Deserialize)]
struct LayerFile {
    #[serde(default)]
    workspace: Option<WorkspaceConfig>,
    #[serde(default)]
    approvals: Option<ApprovalsConfig>,
    #[serde(default)]
    tui: Option<TuiLayer>,
}

#[derive(Debug, Default, Deserialize)]
struct TuiLayer {
    #[serde(default)]
    keys: BTreeMap<String, String>,
}

pub fn user_config_file() -> Option<PathBuf> {
    lazyhand_secrets::user_config_path()
}

pub fn load_effective_config(
    workspace_root: Option<&Path>,
) -> Result<EffectiveWorkspaceConfig, String> {
    let mut merged = toml::Value::Table(toml::Table::new());
    let mut provenance = BTreeMap::new();
    let user_path = user_config_file();
    if let Some(path) = &user_path
        && path.is_file()
    {
        let value = read_toml(path, "user")?;
        merge_tables(&mut merged, &value, ConfigLayer::User, "", &mut provenance);
    }
    let workspace_path = workspace_root.map(|root| root.join("lazyhand.toml"));
    if let Some(path) = &workspace_path
        && path.is_file()
    {
        let value = read_toml(path, "workspace")?;
        merge_tables(
            &mut merged,
            &value,
            ConfigLayer::Workspace,
            "",
            &mut provenance,
        );
    }
    let parsed: LayerFile = merged
        .clone()
        .try_into()
        .map_err(|e| format!("invalid merged config: {e}"))?;
    Ok(EffectiveWorkspaceConfig {
        workspace: parsed.workspace.unwrap_or_default(),
        approvals: parsed.approvals.unwrap_or_default(),
        tui_keys: parsed.tui.map(|tui| tui.keys).unwrap_or_default(),
        provenance,
        user_path,
        workspace_path,
        raw: merged,
    })
}

fn read_toml(path: &Path, layer: &str) -> Result<Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read {layer} config {}: {e}", path.display()))?;
    toml::from_str(&text)
        .map_err(|e| format!("invalid TOML in {layer} config {}: {e}", path.display()))
}

fn merge_tables(
    dest: &mut Value,
    src: &Value,
    layer: ConfigLayer,
    prefix: &str,
    provenance: &mut BTreeMap<String, ConfigLayer>,
) {
    let (Some(dest_table), Some(src_table)) = (dest.as_table_mut(), src.as_table()) else {
        *dest = src.clone();
        return;
    };
    for (key, value) in src_table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match (dest_table.get_mut(key), value) {
            (Some(existing), Value::Table(_))
                if existing.is_table()
                    && matches!(
                        key.as_str(),
                        "providers" | "mcp" | "tui" | "workspace" | "approvals" | "defaults"
                    ) =>
            {
                merge_tables(existing, value, layer, &path, provenance);
            }
            (Some(existing), Value::Table(_)) if key == "keys" && existing.is_table() => {
                merge_tables(existing, value, layer, &path, provenance);
            }
            _ => {
                dest_table.insert(key.clone(), value.clone());
                provenance.insert(path, layer);
            }
        }
    }
}

pub fn workflow_hash(lua: &str, manifest: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(lua.as_bytes());
    hasher.update(b"\n");
    hasher.update(manifest.as_bytes());
    crate::merge::hex_encode(&hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_overrides_user_and_records_provenance() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("user.toml");
        let workspace = tmp.path().join("ws");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(
            &user,
            "[defaults]\nprovider = \"ollama\"\n[tui.keys]\nrun = \"r\"\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("lazyhand.toml"),
            "[defaults]\nprovider = \"grok\"\n[tui.keys]\nrun = \"R\"\nquit = \"q\"\n",
        )
        .unwrap();
        unsafe {
            std::env::set_var(lazyhand_secrets::CONFIG_DIR_ENV, tmp.path());
        }
        std::fs::rename(&user, tmp.path().join("lazyhand.toml")).unwrap();
        let loaded = load_effective_config(Some(&workspace)).unwrap();
        assert_eq!(loaded.raw["defaults"]["provider"].as_str(), Some("grok"));
        assert_eq!(loaded.tui_keys.get("run").map(String::as_str), Some("R"));
        assert_eq!(loaded.tui_keys.get("quit").map(String::as_str), Some("q"));
        assert_eq!(
            loaded.provenance.get("defaults.provider"),
            Some(&ConfigLayer::Workspace)
        );
        unsafe {
            std::env::remove_var(lazyhand_secrets::CONFIG_DIR_ENV);
        }
    }

    #[test]
    fn malformed_toml_names_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("lazyhand.toml"), "[[[broken").unwrap();
        let err = load_effective_config(Some(tmp.path())).unwrap_err();
        assert!(err.contains("workspace config"), "{err}");
        assert!(err.contains("lazyhand.toml"), "{err}");
    }
}
