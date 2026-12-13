use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum SecretOrLiteral {
    Literal(String),
    Secret { secret: String },
}

impl SecretOrLiteral {
    pub fn secret_name(&self) -> Option<&str> {
        match self {
            SecretOrLiteral::Literal(_) => None,
            SecretOrLiteral::Secret { secret } => Some(secret.as_str()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerConfig {
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: IndexMap<String, SecretOrLiteral>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: IndexMap<String, SecretOrLiteral>,
}

impl McpServerConfig {
    pub fn validate(&self, name: &str) -> Result<(), String> {
        match (&self.command, &self.url) {
            (Some(command), None) => {
                if command.trim().is_empty() {
                    return Err(format!("mcp server `{name}` has an empty command"));
                }
                if !self.headers.is_empty() {
                    return Err(format!(
                        "mcp server `{name}` is a stdio transport and cannot set headers"
                    ));
                }
                Ok(())
            }
            (None, Some(url)) => {
                if url.trim().is_empty() {
                    return Err(format!("mcp server `{name}` has an empty url"));
                }
                if !self.args.is_empty() || !self.env.is_empty() {
                    return Err(format!(
                        "mcp server `{name}` is an HTTP transport and cannot set command args or env"
                    ));
                }
                Ok(())
            }
            (Some(_), Some(_)) => Err(format!(
                "mcp server `{name}` cannot set both command and url"
            )),
            (None, None) => Err(format!("mcp server `{name}` requires command or url")),
        }
    }

    pub fn is_http(&self) -> bool {
        self.url.is_some()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpConfig {
    pub servers: IndexMap<String, McpServerConfig>,
}

#[derive(Debug, Deserialize)]
struct McpFile {
    #[serde(default)]
    mcp: IndexMap<String, McpServerConfig>,
}

impl McpConfig {
    pub fn load(start: &Path) -> Result<Self, String> {
        let mut servers = IndexMap::new();
        let mut paths = Vec::new();
        if let Some(path) = user_config_path() {
            paths.push(path);
        }
        if let Some(path) = discover_toml(start)
            && !paths.iter().any(|existing| existing == &path)
        {
            paths.push(path);
        }
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&path)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
            let parsed: McpFile = toml::from_str(&text)
                .map_err(|err| format!("invalid MCP config in {}: {err}", path.display()))?;
            for (name, server) in parsed.mcp {
                server.validate(&name)?;
                servers.insert(name, server);
            }
        }
        Ok(Self { servers })
    }
}

fn user_config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("lazyhand").join("lazyhand.toml"))
}

fn discover_toml(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        let candidate = dir.join("lazyhand.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        cur = dir.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stdio_and_http_secret_refs() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("lazyhand.toml"),
            r#"
[providers.ollama]
kind = "ollama"

[mcp.github]
command = "server"
args = ["--stdio"]
env = { GITHUB_TOKEN = { secret = "GITHUB_TOKEN" } }

[mcp.remote]
url = "https://mcp.example/mcp"
headers = { Authorization = { secret = "MCP_TOKEN" } }
"#,
        )
        .unwrap();
        let cfg = McpConfig::load(tmp.path()).unwrap();
        assert!(matches!(
            cfg.servers["github"].env["GITHUB_TOKEN"].secret_name(),
            Some("GITHUB_TOKEN")
        ));
        assert!(cfg.servers["remote"].is_http());
        assert!(matches!(
            cfg.servers["remote"].headers["Authorization"].secret_name(),
            Some("MCP_TOKEN")
        ));
    }

    #[test]
    fn rejects_mixed_transports() {
        let server = McpServerConfig {
            command: Some("server".into()),
            args: Vec::new(),
            env: IndexMap::new(),
            url: Some("https://example".into()),
            headers: IndexMap::new(),
        };
        assert!(server.validate("mixed").is_err());
    }
}
