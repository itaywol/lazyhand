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
    Bedrock,
    #[value(name = "grok-build", alias = "grok_build")]
    GrokBuild,
}

impl ProviderPreset {
    pub(crate) fn spec(self) -> PresetSpec {
        self.core().spec()
    }

    pub(crate) fn cli_name(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Openrouter => "openrouter",
            Self::Ollama => "ollama",
            Self::OpenaiCompat => "openai-compat",
            Self::Grok => "grok",
            Self::Bedrock => "bedrock",
            Self::GrokBuild => "grok-build",
        }
    }

    fn core(self) -> CorePreset {
        match self {
            Self::Openai => CorePreset::Openai,
            Self::Openrouter => CorePreset::Openrouter,
            Self::Ollama => CorePreset::Ollama,
            Self::OpenaiCompat => CorePreset::OpenaiCompat,
            Self::Grok => CorePreset::Grok,
            Self::Bedrock => CorePreset::Bedrock,
            Self::GrokBuild => CorePreset::GrokBuild,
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
            CorePreset::Bedrock => Self::Bedrock,
            CorePreset::GrokBuild => Self::GrokBuild,
        }
    }
}
