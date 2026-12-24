use clap::ValueEnum;
pub(crate) use lazyhand_providers::PresetSpec;
use lazyhand_providers::ProviderPreset as CorePreset;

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

impl ProviderPreset {
    pub(crate) fn spec(self) -> PresetSpec {
        self.core().spec()
    }

    fn core(self) -> CorePreset {
        match self {
            Self::Openai => CorePreset::Openai,
            Self::Openrouter => CorePreset::Openrouter,
            Self::Ollama => CorePreset::Ollama,
            Self::OpenaiCompat => CorePreset::OpenaiCompat,
            Self::Grok => CorePreset::Grok,
        }
    }
}

impl From<CorePreset> for ProviderPreset {
    fn from(value: CorePreset) -> Self {
        match value {
            CorePreset::Openai => Self::Openai,
            CorePreset::Openrouter => Self::Openrouter,
            CorePreset::Ollama => Self::Ollama,
            CorePreset::OpenaiCompat => Self::OpenaiCompat,
            CorePreset::Grok => Self::Grok,
        }
    }
}

pub(crate) fn preset_for_alias(alias: &str) -> Option<ProviderPreset> {
    CorePreset::from_alias(alias).map(Into::into)
}

#[cfg(feature = "setup")]
pub(crate) fn provider_def(
    spec: &PresetSpec,
    model: &str,
    base_url: Option<&str>,
    command: Option<&str>,
) -> lazyhand_providers::ProviderDef {
    spec.provider_def(model, base_url, command)
}

pub(crate) fn kind_name(kind: lazyhand_providers::ProviderKind) -> &'static str {
    kind.as_str()
}

pub(crate) fn valid_alias(alias: &str) -> bool {
    lazyhand_providers::valid_alias(alias)
}

pub(crate) fn detect_preset() -> Option<ProviderPreset> {
    CorePreset::detect().map(Into::into)
}
