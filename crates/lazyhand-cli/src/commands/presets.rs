use clap::ValueEnum;
use lazyhand_providers::ProviderKind;
#[cfg(feature = "setup")]
use lazyhand_providers::{ApiKeyConfig, ProviderDef};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum ProviderPreset {
    Openai,
    Openrouter,
    Ollama,
    #[value(name = "openai-compat", alias = "openai_compat")]
    OpenaiCompat,
    #[value(alias = "grok_cli", alias = "grok-cli")]
    Grok,
}

pub(crate) struct PresetSpec {
    #[cfg_attr(not(feature = "setup"), allow(dead_code))]
    pub(crate) alias: &'static str,
    pub(crate) kind: ProviderKind,
    pub(crate) model: &'static str,
    pub(crate) base_url: Option<&'static str>,
    pub(crate) secret: Option<&'static str>,
    pub(crate) max_context_tokens: u64,
    pub(crate) max_output_tokens: u64,
}

impl ProviderPreset {
    pub(crate) fn spec(self) -> PresetSpec {
        match self {
            ProviderPreset::Openai => PresetSpec {
                alias: "openai",
                kind: ProviderKind::OpenaiCompat,
                model: "gpt-4o-mini",
                base_url: Some("https://api.openai.com/v1"),
                secret: Some("OPENAI_API_KEY"),
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            ProviderPreset::Openrouter => PresetSpec {
                alias: "openrouter",
                kind: ProviderKind::OpenaiCompat,
                model: "openai/gpt-4o-mini",
                base_url: Some("https://openrouter.ai/api/v1"),
                secret: Some("OPENROUTER_API_KEY"),
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            ProviderPreset::Ollama => PresetSpec {
                alias: "ollama",
                kind: ProviderKind::Ollama,
                model: "gpt-oss:20b",
                base_url: Some("http://127.0.0.1:11434"),
                secret: None,
                max_context_tokens: 32_768,
                max_output_tokens: 4_096,
            },
            ProviderPreset::OpenaiCompat => PresetSpec {
                alias: "openai-compat",
                kind: ProviderKind::OpenaiCompat,
                model: "gpt-4o-mini",
                base_url: None,
                secret: Some("OPENAI_API_KEY"),
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            ProviderPreset::Grok => PresetSpec {
                alias: "grok",
                kind: ProviderKind::GrokCli,
                model: "grok",
                base_url: None,
                secret: None,
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
        }
    }
}

pub(crate) fn preset_for_alias(alias: &str) -> Option<ProviderPreset> {
    match alias {
        "openai" => Some(ProviderPreset::Openai),
        "openrouter" => Some(ProviderPreset::Openrouter),
        "ollama" => Some(ProviderPreset::Ollama),
        "openai-compat" | "openai_compat" => Some(ProviderPreset::OpenaiCompat),
        "grok" | "grok-cli" | "grok_cli" => Some(ProviderPreset::Grok),
        _ => None,
    }
}

#[cfg(feature = "setup")]
pub(crate) fn provider_def(
    spec: &PresetSpec,
    model: &str,
    base_url: Option<&str>,
    command: Option<&str>,
) -> ProviderDef {
    ProviderDef {
        kind: spec.kind,
        base_url: base_url.map(str::to_string),
        model: Some(model.to_string()),
        api_key: spec.secret.map(|secret| ApiKeyConfig {
            secret: secret.to_string(),
        }),
        reasoning_effort: None,
        max_context_tokens: Some(spec.max_context_tokens),
        max_output_tokens: Some(spec.max_output_tokens),
        command: command.filter(|value| *value != "grok").map(str::to_string),
    }
}

pub(crate) fn kind_name(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Mock => "mock",
        ProviderKind::Systemone => "systemone",
        ProviderKind::Ollama => "ollama",
        ProviderKind::OpenaiCompat => "openai_compat",
        ProviderKind::GrokCli => "grok_cli",
    }
}

pub(crate) fn valid_alias(alias: &str) -> bool {
    let mut chars = alias.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || ch == '-')
}
