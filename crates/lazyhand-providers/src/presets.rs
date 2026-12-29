use crate::config::{ApiKeyConfig, ProviderDef, ProviderKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderPreset {
    Openai,
    Openrouter,
    Ollama,
    OpenaiCompat,
    Grok,
    Bedrock,
    GrokBuild,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetSpec {
    pub alias: &'static str,
    pub kind: ProviderKind,
    pub model: &'static str,
    pub base_url: Option<&'static str>,
    pub region: Option<&'static str>,
    pub secret: Option<&'static str>,
    pub reasoning_effort: Option<&'static str>,
    pub max_context_tokens: u64,
    pub max_output_tokens: u64,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mock => "mock",
            Self::Systemone => "systemone",
            Self::Ollama => "ollama",
            Self::OpenaiCompat => "openai_compat",
            Self::GrokCli => "grok_cli",
            Self::Bedrock => "bedrock",
            Self::GrokBuild => "grok_build",
        }
    }

    pub fn uses_base_url(self) -> bool {
        !matches!(self, Self::GrokCli | Self::Bedrock | Self::GrokBuild)
    }

    pub fn uses_command(self) -> bool {
        matches!(self, Self::GrokCli)
    }

    pub fn uses_region(self) -> bool {
        matches!(self, Self::Bedrock)
    }

    pub fn uses_profile(self) -> bool {
        matches!(self, Self::Bedrock)
    }

    pub fn user_global_only(self) -> bool {
        matches!(self, Self::Bedrock | Self::GrokBuild)
    }

    pub fn raised_limits(self) -> bool {
        !matches!(self, Self::Ollama)
    }
}

impl ProviderPreset {
    pub fn spec(self) -> PresetSpec {
        match self {
            Self::Openai => PresetSpec {
                alias: "openai",
                kind: ProviderKind::OpenaiCompat,
                model: "gpt-4o-mini",
                base_url: Some("https://api.openai.com/v1"),
                region: None,
                secret: Some("OPENAI_API_KEY"),
                reasoning_effort: None,
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            Self::Openrouter => PresetSpec {
                alias: "openrouter",
                kind: ProviderKind::OpenaiCompat,
                model: "openai/gpt-4o-mini",
                base_url: Some("https://openrouter.ai/api/v1"),
                region: None,
                secret: Some("OPENROUTER_API_KEY"),
                reasoning_effort: None,
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            Self::Ollama => PresetSpec {
                alias: "ollama",
                kind: ProviderKind::Ollama,
                model: "gpt-oss:20b",
                base_url: Some("http://127.0.0.1:11434"),
                region: None,
                secret: None,
                reasoning_effort: None,
                max_context_tokens: 32_768,
                max_output_tokens: 4_096,
            },
            Self::OpenaiCompat => PresetSpec {
                alias: "openai-compat",
                kind: ProviderKind::OpenaiCompat,
                model: "gpt-4o-mini",
                base_url: None,
                region: None,
                secret: Some("OPENAI_API_KEY"),
                reasoning_effort: None,
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            Self::Grok => PresetSpec {
                alias: "grok",
                kind: ProviderKind::GrokCli,
                model: "grok",
                base_url: None,
                region: None,
                secret: None,
                reasoning_effort: None,
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            Self::Bedrock => PresetSpec {
                alias: "bedrock",
                kind: ProviderKind::Bedrock,
                model: "us.xai.grok-4.7",
                base_url: None,
                region: Some("us-east-1"),
                secret: None,
                reasoning_effort: Some("medium"),
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            Self::GrokBuild => PresetSpec {
                alias: "grok_build",
                kind: ProviderKind::GrokBuild,
                model: "grok-4.7",
                base_url: None,
                region: None,
                secret: None,
                reasoning_effort: Some("medium"),
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
        }
    }

    pub fn from_alias(alias: &str) -> Option<Self> {
        match alias {
            "openai" => Some(Self::Openai),
            "openrouter" => Some(Self::Openrouter),
            "ollama" => Some(Self::Ollama),
            "openai-compat" | "openai_compat" => Some(Self::OpenaiCompat),
            "grok" | "grok-cli" | "grok_cli" => Some(Self::Grok),
            "bedrock" => Some(Self::Bedrock),
            "grok_build" | "grok-build" => Some(Self::GrokBuild),
            _ => None,
        }
    }

    pub fn detect() -> Option<Self> {
        if env_set("OPENAI_API_KEY") {
            return Some(Self::Openai);
        }
        if env_set("OPENROUTER_API_KEY") {
            return Some(Self::Openrouter);
        }
        if ollama_port_open() {
            return Some(Self::Ollama);
        }
        if which::which("grok").is_ok() {
            return Some(Self::Grok);
        }
        None
    }
}

impl PresetSpec {
    pub fn provider_def(
        &self,
        model: &str,
        base_url: Option<&str>,
        command: Option<&str>,
        region: Option<&str>,
        profile: Option<&str>,
    ) -> ProviderDef {
        ProviderDef {
            kind: self.kind,
            base_url: base_url.map(str::to_string),
            model: Some(model.to_string()),
            api_key: self.secret.map(|secret| ApiKeyConfig {
                secret: secret.to_string(),
            }),
            reasoning_effort: self.reasoning_effort.map(str::to_string),
            max_context_tokens: Some(self.max_context_tokens),
            max_output_tokens: Some(self.max_output_tokens),
            command: command.filter(|value| *value != "grok").map(str::to_string),
            region: region.or(self.region).map(str::to_string),
            profile: profile.map(str::to_string),
            role_arn: None,
            session_tags: Default::default(),
        }
    }
}

pub fn valid_alias(alias: &str) -> bool {
    let mut chars = alias.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || ch == '-')
}

fn env_set(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !value.trim().is_empty())
}

fn ollama_port_open() -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 11434));
    std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(200)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bedrock_and_grok_build_specs_and_capabilities() {
        assert_eq!(ProviderKind::Bedrock.as_str(), "bedrock");
        assert_eq!(ProviderKind::GrokBuild.as_str(), "grok_build");

        assert!(!ProviderKind::Bedrock.uses_base_url());
        assert!(!ProviderKind::Bedrock.uses_command());
        assert!(ProviderKind::Bedrock.uses_region());
        assert!(ProviderKind::Bedrock.uses_profile());
        assert!(ProviderKind::Bedrock.user_global_only());
        assert!(ProviderKind::Bedrock.raised_limits());

        assert!(!ProviderKind::GrokBuild.uses_base_url());
        assert!(!ProviderKind::GrokBuild.uses_command());
        assert!(!ProviderKind::GrokBuild.uses_region());
        assert!(!ProviderKind::GrokBuild.uses_profile());
        assert!(ProviderKind::GrokBuild.user_global_only());
        assert!(ProviderKind::GrokBuild.raised_limits());

        assert!(!ProviderKind::OpenaiCompat.uses_region());
        assert!(!ProviderKind::OpenaiCompat.uses_profile());
        assert!(!ProviderKind::OpenaiCompat.user_global_only());
        assert!(!ProviderKind::GrokCli.user_global_only());

        assert_eq!(
            ProviderPreset::from_alias("bedrock"),
            Some(ProviderPreset::Bedrock)
        );
        assert_eq!(
            ProviderPreset::from_alias("grok_build"),
            Some(ProviderPreset::GrokBuild)
        );
        assert_eq!(
            ProviderPreset::from_alias("grok-build"),
            Some(ProviderPreset::GrokBuild)
        );

        let bedrock = ProviderPreset::Bedrock.spec();
        assert_eq!(bedrock.alias, "bedrock");
        assert_eq!(bedrock.kind, ProviderKind::Bedrock);
        assert_eq!(bedrock.model, "us.xai.grok-4.7");
        assert_eq!(bedrock.region, Some("us-east-1"));
        assert_eq!(bedrock.reasoning_effort, Some("medium"));
        assert!(bedrock.base_url.is_none());
        assert!(bedrock.secret.is_none());

        let bedrock_default = bedrock.provider_def(bedrock.model, None, None, None, None);
        assert_eq!(bedrock_default.kind, ProviderKind::Bedrock);
        assert_eq!(bedrock_default.model.as_deref(), Some("us.xai.grok-4.7"));
        assert_eq!(bedrock_default.region.as_deref(), Some("us-east-1"));
        assert_eq!(bedrock_default.profile, None);
        assert_eq!(bedrock_default.reasoning_effort.as_deref(), Some("medium"));
        assert!(bedrock_default.api_key.is_none());
        assert!(bedrock_default.base_url.is_none());
        assert!(bedrock_default.command.is_none());

        let bedrock_custom =
            bedrock.provider_def(bedrock.model, None, None, Some("eu-west-1"), Some("work"));
        assert_eq!(bedrock_custom.region.as_deref(), Some("eu-west-1"));
        assert_eq!(bedrock_custom.profile.as_deref(), Some("work"));

        let grok_build = ProviderPreset::GrokBuild.spec();
        assert_eq!(grok_build.alias, "grok_build");
        assert_eq!(grok_build.kind, ProviderKind::GrokBuild);
        assert_eq!(grok_build.model, "grok-4.7");
        assert_eq!(grok_build.region, None);
        assert_eq!(grok_build.reasoning_effort, Some("medium"));
        assert!(grok_build.base_url.is_none());
        assert!(grok_build.secret.is_none());

        let grok_build_def = grok_build.provider_def(grok_build.model, None, None, None, None);
        assert_eq!(grok_build_def.kind, ProviderKind::GrokBuild);
        assert_eq!(grok_build_def.model.as_deref(), Some("grok-4.7"));
        assert_eq!(grok_build_def.reasoning_effort.as_deref(), Some("medium"));
        assert!(grok_build_def.api_key.is_none());
        assert!(grok_build_def.base_url.is_none());
        assert!(grok_build_def.command.is_none());
        assert!(grok_build_def.region.is_none());
        assert!(grok_build_def.profile.is_none());
    }
}
