use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::{ProviderKind, UserConfig};
use crate::grok_cli::{
    CURSOR_MANAGED_GROK_MODEL, GROK_SYSTEM_PROMPT_MODEL, system_prompt_override_applies,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HintSeverity {
    Info,
    Warn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HintFix {
    SetProviderModel { alias: String, model: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigHint {
    pub id: String,
    pub severity: HintSeverity,
    pub message: String,
    pub fix: Option<HintFix>,
}

impl ConfigHint {
    pub fn apply_label(&self) -> Option<String> {
        self.fix
            .as_ref()
            .map(|HintFix::SetProviderModel { alias, model }| {
                format!("set {alias} model to {model}")
            })
    }
}

pub fn collect_config_hints(cfg: &UserConfig) -> Vec<ConfigHint> {
    let mut hints = Vec::new();
    for (alias, def) in &cfg.providers {
        if def.kind != ProviderKind::GrokCli {
            continue;
        }
        let model = def.model.as_deref().unwrap_or("grok");
        if system_prompt_override_applies(model) {
            continue;
        }
        hints.push(ConfigHint {
            id: format!("grok.system_prompt.{alias}"),
            severity: HintSeverity::Warn,
            message: format!(
                "Grok CLI `{alias}` is using Cursor-managed `{CURSOR_MANAGED_GROK_MODEL}`, which ignores `--system-prompt-override`. Lazyhand folds the system prompt into the user message; switch the model to `{GROK_SYSTEM_PROMPT_MODEL}` to restore a dedicated system prompt."
            ),
            fix: Some(HintFix::SetProviderModel {
                alias: alias.clone(),
                model: GROK_SYSTEM_PROMPT_MODEL.into(),
            }),
        });
    }
    hints
}

pub fn format_config_hints(hints: &[ConfigHint]) -> String {
    let mut out = String::new();
    for hint in hints {
        out.push_str(&format!("hint: {}\n", hint.message));
        if let Some(label) = hint.apply_label() {
            out.push_str(&format!("  fix: {label}\n"));
        }
    }
    out
}

pub fn apply_hint_fix(
    cfg: &UserConfig,
    loaded_paths: &[PathBuf],
    hint: &ConfigHint,
) -> Result<PathBuf, String> {
    let Some(HintFix::SetProviderModel { alias, model }) = &hint.fix else {
        return Err("this hint has no automatic fix".into());
    };
    let mut def = cfg
        .providers
        .get(alias)
        .cloned()
        .ok_or_else(|| format!("provider `{alias}` is not configured"))?;
    def.model = Some(model.clone());
    let path = provider_write_path(loaded_paths, alias)?;
    UserConfig::update_provider_file(&path, alias, &def)?;
    Ok(path)
}

fn provider_write_path(loaded_paths: &[PathBuf], alias: &str) -> Result<PathBuf, String> {
    for path in loaded_paths.iter().rev() {
        if file_has_provider(path, alias) {
            return Ok(path.clone());
        }
    }
    if let Some(path) = loaded_paths.last() {
        return Ok(path.clone());
    }
    UserConfig::default_config_path()
        .ok_or_else(|| "no user config directory is available".to_string())
}

fn file_has_provider(path: &Path, alias: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(parsed) = toml::from_str::<UserConfig>(&text) else {
        return false;
    };
    parsed.providers.contains_key(alias)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderDef;

    fn grok_cfg(model: &str) -> UserConfig {
        let mut cfg = UserConfig::default();
        cfg.providers.insert(
            "grok".into(),
            ProviderDef {
                kind: ProviderKind::GrokCli,
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
                base_url: None,
                model: Some(model.into()),
                api_key: None,
                reasoning_effort: None,
                max_context_tokens: None,
                max_output_tokens: None,
                command: None,
            },
        );
        cfg
    }

    #[test]
    fn grok_cursor_model_emits_an_applicable_hint() {
        assert!(collect_config_hints(&grok_cfg("grok-4")).is_empty());
        let hints = collect_config_hints(&grok_cfg("grok-4.7"));
        assert_eq!(hints.len(), 1, "{hints:?}");
        assert!(hints[0].message.contains("grok-4.7"), "{hints:?}");
        assert_eq!(
            hints[0].fix,
            Some(HintFix::SetProviderModel {
                alias: "grok".into(),
                model: "grok-4".into(),
            })
        );

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("lazyhand.toml");
        std::fs::write(
            &path,
            "[providers.grok]\nkind = \"grok_cli\"\nmodel = \"grok-4.7\"\n",
        )
        .unwrap();
        let cfg = grok_cfg("grok-4.7");
        apply_hint_fix(&cfg, std::slice::from_ref(&path), &hints[0]).unwrap();
        let saved: UserConfig = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.providers["grok"].model.as_deref(), Some("grok-4"));
    }
}
