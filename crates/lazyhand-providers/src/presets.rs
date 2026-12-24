use crate::config::{ApiKeyConfig, ProviderDef, ProviderKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderPreset {
    Openai,
    Openrouter,
    Ollama,
    OpenaiCompat,
    Grok,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetSpec {
    pub alias: &'static str,
    pub kind: ProviderKind,
    pub model: &'static str,
    pub base_url: Option<&'static str>,
    pub secret: Option<&'static str>,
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
        }
    }

    pub fn uses_base_url(self) -> bool {
        !matches!(self, Self::GrokCli)
    }

    pub fn uses_command(self) -> bool {
        matches!(self, Self::GrokCli)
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
                secret: Some("OPENAI_API_KEY"),
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            Self::Openrouter => PresetSpec {
                alias: "openrouter",
                kind: ProviderKind::OpenaiCompat,
                model: "openai/gpt-4o-mini",
                base_url: Some("https://openrouter.ai/api/v1"),
                secret: Some("OPENROUTER_API_KEY"),
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            Self::Ollama => PresetSpec {
                alias: "ollama",
                kind: ProviderKind::Ollama,
                model: "gpt-oss:20b",
                base_url: Some("http://127.0.0.1:11434"),
                secret: None,
                max_context_tokens: 32_768,
                max_output_tokens: 4_096,
            },
            Self::OpenaiCompat => PresetSpec {
                alias: "openai-compat",
                kind: ProviderKind::OpenaiCompat,
                model: "gpt-4o-mini",
                base_url: None,
                secret: Some("OPENAI_API_KEY"),
                max_context_tokens: 128_000,
                max_output_tokens: 16_384,
            },
            Self::Grok => PresetSpec {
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

    pub fn from_alias(alias: &str) -> Option<Self> {
        match alias {
            "openai" => Some(Self::Openai),
            "openrouter" => Some(Self::Openrouter),
            "ollama" => Some(Self::Ollama),
            "openai-compat" | "openai_compat" => Some(Self::OpenaiCompat),
            "grok" | "grok-cli" | "grok_cli" => Some(Self::Grok),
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
    ) -> ProviderDef {
        ProviderDef {
            kind: self.kind,
            base_url: base_url.map(str::to_string),
            model: Some(model.to_string()),
            api_key: self.secret.map(|secret| ApiKeyConfig {
                secret: secret.to_string(),
            }),
            reasoning_effort: None,
            max_context_tokens: Some(self.max_context_tokens),
            max_output_tokens: Some(self.max_output_tokens),
            command: command.filter(|value| *value != "grok").map(str::to_string),
        }
    }

    pub fn raised_limits(&self) -> bool {
        self.kind.raised_limits()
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
