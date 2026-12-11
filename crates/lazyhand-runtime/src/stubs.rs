use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellStub {
    pub program: String,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub exit_code: i32,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
}

impl ShellStub {
    pub fn matches(&self, program: &str, args: &[String]) -> bool {
        (self.program == program || self.program == "*")
            && self.args.as_ref().is_none_or(|expected| expected == args)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpStub {
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub url_contains: Option<String>,
    #[serde(default = "default_status")]
    pub status: u16,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub body: String,
}

impl HttpStub {
    pub fn matches(&self, method: &str, url: &str) -> bool {
        self.method
            .as_deref()
            .is_none_or(|m| m.eq_ignore_ascii_case(method))
            && self
                .url_contains
                .as_deref()
                .is_none_or(|pat| url.contains(pat))
    }
}

fn default_status() -> u16 {
    200
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DryRunStubs {
    #[serde(default)]
    pub shell: Vec<ShellStub>,
    #[serde(default)]
    pub http: Vec<HttpStub>,
}

impl DryRunStubs {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read stubs file {}: {e}", path.display()))?;
        if path.extension().and_then(|s| s.to_str()) == Some("json") {
            serde_json::from_str(&text)
                .map_err(|e| format!("invalid JSON stubs file {}: {e}", path.display()))
        } else {
            lazyhand_format::yaml::parse_yaml(
                camino::Utf8Path::from_path(path)
                    .unwrap_or_else(|| camino::Utf8Path::new("stubs.yaml")),
                &text,
                0,
            )
            .map_err(|e| e.to_string())
        }
    }

    pub fn match_shell(&self, program: &str, args: &[String]) -> ShellStub {
        self.shell
            .iter()
            .rev()
            .find(|stub| stub.matches(program, args))
            .cloned()
            .unwrap_or_else(|| ShellStub {
                program: program.to_string(),
                args: Some(args.to_vec()),
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            })
    }

    pub fn match_http(&self, method: &str, url: &str) -> HttpStub {
        self.http
            .iter()
            .rev()
            .find(|stub| stub.matches(method, url))
            .cloned()
            .unwrap_or_else(|| HttpStub {
                method: Some(method.to_string()),
                url_contains: None,
                status: 200,
                headers: HashMap::new(),
                body: String::new(),
            })
    }
}
