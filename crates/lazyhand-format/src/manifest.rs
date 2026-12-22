use std::time::Duration;

use bytesize::ByteSize;
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum SchemaVersion {
    #[serde(rename = "lazyhand/1")]
    V1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ParamType {
    String,
    Number,
    Integer,
    Boolean,
    Path,
    Array,
    Object,
    Any,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    #[serde(rename = "type")]
    pub param_type: ParamType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub max_chars: Option<usize>,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub description: Option<String>,
}

impl ParamSpec {
    /// Validate a JSON value against this parameter's declared type.
    pub fn matches_value(&self, val: &serde_json::Value) -> bool {
        match self.param_type {
            ParamType::String | ParamType::Path => val.is_string(),
            ParamType::Number => val.is_number(),
            ParamType::Integer => val.is_i64() || val.is_u64(),
            ParamType::Boolean => val.is_boolean(),
            ParamType::Array => val.is_array(),
            ParamType::Object => val.is_object(),
            ParamType::Any => true,
        }
    }
}

/// Human-friendly duration (e.g. "15m", "120s", "500ms") or integer seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DurationSpec(pub Duration);

impl DurationSpec {
    pub fn as_duration(&self) -> Duration {
        self.0
    }
}

impl std::fmt::Display for DurationSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", humantime::format_duration(self.0))
    }
}

impl Serialize for DurationSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for DurationSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Str(String),
            Secs(u64),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Str(s) => humantime::parse_duration(&s)
                .map(DurationSpec)
                .map_err(serde::de::Error::custom),
            Raw::Secs(secs) => Ok(DurationSpec(Duration::from_secs(secs))),
        }
    }
}

impl JsonSchema for DurationSpec {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("DurationSpec")
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <String as JsonSchema>::json_schema(generator)
    }
}

/// Human-friendly byte size (e.g. "1GiB", "256MiB", "10MB") or integer bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteSizeSpec(pub u64);

impl ByteSizeSpec {
    pub fn as_u64(&self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for ByteSizeSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", ByteSize::b(self.0))
    }
}

impl Serialize for ByteSizeSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ByteSizeSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Str(String),
            Bytes(u64),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Str(s) => s
                .parse::<ByteSize>()
                .map(|b| ByteSizeSpec(b.as_u64()))
                .map_err(serde::de::Error::custom),
            Raw::Bytes(b) => Ok(ByteSizeSpec(b)),
        }
    }
}

impl JsonSchema for ByteSizeSpec {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("ByteSizeSpec")
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <String as JsonSchema>::json_schema(generator)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderLimitsSpec {
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub write: Vec<String>,
}

fn default_timeout() -> DurationSpec {
    DurationSpec(Duration::from_secs(300))
}

fn default_max_output_bytes() -> u64 {
    ByteSize::mib(10).as_u64()
}

fn default_max_judge_calls() -> u32 {
    100
}

fn default_max_agent_steps() -> u32 {
    32
}

fn default_max_agent_tokens() -> u64 {
    32_768
}

fn default_max_context_tokens() -> u64 {
    8_192
}

fn default_max_output_tokens() -> u64 {
    default_max_agent_tokens()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LimitsSpec {
    #[serde(default = "default_timeout")]
    pub timeout: DurationSpec,
    #[serde(default)]
    pub memory: Option<ByteSizeSpec>,
    #[serde(default)]
    pub folders: FolderLimitsSpec,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default, rename = "limitRuntimeHosts", alias = "limit_runtime_hosts")]
    pub limit_runtime_hosts: bool,
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: u64,
    #[serde(default = "default_max_judge_calls")]
    pub max_judge_calls: u32,
    /// Ceiling for `agent.run` model turns. Callers can only narrow it.
    #[serde(default = "default_max_agent_steps")]
    pub max_agent_steps: u32,
    /// Ceiling for tokens charged to one `agent.run`. Callers can only narrow it.
    #[serde(default = "default_max_agent_tokens")]
    pub max_agent_tokens: u64,
    /// Ceiling for the agent transcript. Callers can only narrow it.
    #[serde(default = "default_max_context_tokens")]
    pub max_context_tokens: u64,
    /// Per-turn completion cap for `agent.run`. Callers and providers can only narrow it.
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u64,
}

impl Default for LimitsSpec {
    fn default() -> Self {
        Self {
            timeout: default_timeout(),
            memory: None,
            folders: FolderLimitsSpec::default(),
            hosts: Vec::new(),
            limit_runtime_hosts: false,
            max_output_bytes: default_max_output_bytes(),
            max_judge_calls: default_max_judge_calls(),
            max_agent_steps: default_max_agent_steps(),
            max_agent_tokens: default_max_agent_tokens(),
            max_context_tokens: default_max_context_tokens(),
            max_output_tokens: default_max_output_tokens(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum ActionKind {
    #[serde(rename = "fs.read")]
    FsRead,
    #[serde(rename = "fs.write")]
    FsWrite,
    #[serde(rename = "shell.run")]
    ShellRun,
    #[serde(rename = "http.request")]
    HttpRequest,
    #[serde(rename = "judge.call")]
    JudgeCall,
    #[serde(rename = "secret.use")]
    SecretUse,
    #[serde(rename = "strict.disable")]
    DisableStrictMode,
    #[serde(rename = "workflow.run")]
    WorkflowRun,
    /// Any `introspect.*` method.
    #[serde(rename = "introspect")]
    Introspect,
    #[serde(rename = "introspect.run")]
    IntrospectRun,
    #[serde(rename = "introspect.spec")]
    IntrospectSpec,
    #[serde(rename = "introspect.workspace")]
    IntrospectWorkspace,
    #[serde(rename = "introspect.policy")]
    IntrospectPolicy,
    #[serde(rename = "drafts.write")]
    DraftsWrite,
    #[serde(rename = "drafts.check")]
    DraftsCheck,
    #[serde(rename = "drafts.test")]
    DraftsTest,
    /// Any `mcp.*` method.
    #[serde(rename = "mcp")]
    Mcp,
    #[serde(rename = "mcp.call")]
    McpCall,
    #[serde(rename = "mcp.list")]
    McpList,
    #[serde(rename = "mcp.search")]
    McpSearch,
    #[serde(rename = "custom")]
    Custom,
}

impl std::fmt::Display for ActionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            ActionKind::FsRead => "fs.read",
            ActionKind::FsWrite => "fs.write",
            ActionKind::ShellRun => "shell.run",
            ActionKind::HttpRequest => "http.request",
            ActionKind::JudgeCall => "judge.call",
            ActionKind::SecretUse => "secret.use",
            ActionKind::DisableStrictMode => "strict.disable",
            ActionKind::WorkflowRun => "workflow.run",
            ActionKind::Introspect => "introspect",
            ActionKind::IntrospectRun => "introspect.run",
            ActionKind::IntrospectSpec => "introspect.spec",
            ActionKind::IntrospectWorkspace => "introspect.workspace",
            ActionKind::IntrospectPolicy => "introspect.policy",
            ActionKind::DraftsWrite => "drafts.write",
            ActionKind::DraftsCheck => "drafts.check",
            ActionKind::DraftsTest => "drafts.test",
            ActionKind::Mcp => "mcp",
            ActionKind::McpCall => "mcp.call",
            ActionKind::McpList => "mcp.list",
            ActionKind::McpSearch => "mcp.search",
            ActionKind::Custom => "custom",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum GrantDuration {
    Once,
    #[default]
    Ongoing,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WhenSpec {
    #[serde(default)]
    pub program: Option<Vec<String>>,
    #[serde(default)]
    pub dir: Option<Vec<String>>,
    #[serde(default)]
    pub path_within: Option<Vec<String>>,
    #[serde(default)]
    pub host: Option<Vec<String>>,
    #[serde(default)]
    pub provider: Option<Vec<String>>,
    #[serde(default)]
    pub secret: Option<Vec<String>>,
    #[serde(default)]
    pub custom_name: Option<Vec<String>>,
    /// Sub-workflow path patterns for `workflow.run` (for example `./sub/*`).
    #[serde(default)]
    pub target: Option<Vec<String>>,
    /// Prompt names for `judge.call`. Absent matches any prompt.
    #[serde(default)]
    pub prompt: Option<Vec<String>>,
    /// MCP server names for `mcp.*`. Absent matches any server.
    #[serde(default)]
    pub server: Option<Vec<String>>,
    /// MCP tool names for `mcp.call`. Absent matches any tool.
    #[serde(default)]
    pub tool: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GrantSpec {
    #[serde(default)]
    pub id: Option<String>,
    pub action: ActionKind,
    #[serde(default)]
    pub when: WhenSpec,
    #[serde(default)]
    pub duration: GrantDuration,
    #[serde(default)]
    pub max_uses: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalChannelType {
    #[default]
    Terminal,
    Scripted,
    Deny,
    Allow,
}

fn default_channel_timeout() -> DurationSpec {
    DurationSpec(Duration::from_secs(120))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalChannelSpec {
    #[serde(rename = "type")]
    pub channel_type: ApprovalChannelType,
    #[serde(default = "default_channel_timeout")]
    pub timeout: DurationSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RuleEffect {
    #[default]
    Ask,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRuleSpec {
    #[serde(default)]
    pub id: Option<String>,
    pub action: ActionKind,
    #[serde(default)]
    pub when: WhenSpec,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub effect: RuleEffect,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalConfigSpec {
    #[serde(default)]
    pub default_channel: Option<String>,
    #[serde(default)]
    #[schemars(with = "std::collections::BTreeMap<String, ApprovalChannelSpec>")]
    pub channels: IndexMap<String, ApprovalChannelSpec>,
    #[serde(default)]
    pub rules: Vec<ApprovalRuleSpec>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderPolicy {
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub allow: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretDecl {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub required: bool,
}

/// Tools one MCP server may call. `"*"` is the only wildcard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpAllow {
    All,
    Tools(Vec<String>),
}

impl McpAllow {
    pub fn permits(&self, tool: &str) -> bool {
        match self {
            McpAllow::All => true,
            McpAllow::Tools(tools) => tools.iter().any(|name| name == tool),
        }
    }
}

impl Serialize for McpAllow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            McpAllow::All => serializer.serialize_str("*"),
            McpAllow::Tools(tools) => tools.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for McpAllow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Tools(Vec<String>),
            Star(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Tools(tools) => {
                if tools.iter().any(|tool| tool == "*") {
                    return Err(serde::de::Error::custom(
                        "mcp wildcard \"*\" cannot be mixed with tool names; use \"*\" or a list",
                    ));
                }
                if tools.iter().any(|tool| tool.is_empty()) {
                    return Err(serde::de::Error::custom("mcp tool names must be non-empty"));
                }
                Ok(McpAllow::Tools(tools))
            }
            Raw::Star(star) if star == "*" => Ok(McpAllow::All),
            Raw::Star(other) => Err(serde::de::Error::custom(format!(
                "mcp allow must be a tool list or \"*\", got `{other}`"
            ))),
        }
    }
}

impl JsonSchema for McpAllow {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("McpAllow")
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let _ = generator;
        serde_json::from_value(serde_json::json!({
            "oneOf": [
                { "type": "string", "enum": ["*"] },
                { "type": "array", "items": { "type": "string" } }
            ]
        }))
        .expect("mcp allow schema")
    }
}

pub fn mcp_permits(mcp: &IndexMap<String, McpAllow>, server: &str, tool: &str) -> bool {
    mcp.get(server).is_some_and(|allow| allow.permits(tool))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: SchemaVersion,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_true")]
    pub strict: bool,
    #[serde(default)]
    #[schemars(with = "std::collections::BTreeMap<String, ParamSpec>")]
    pub inputs: IndexMap<String, ParamSpec>,
    #[serde(default)]
    #[schemars(with = "std::collections::BTreeMap<String, ParamSpec>")]
    pub outputs: IndexMap<String, ParamSpec>,
    #[serde(default)]
    pub limits: LimitsSpec,
    #[serde(default)]
    pub grants: Vec<GrantSpec>,
    #[serde(default)]
    pub approvals: ApprovalConfigSpec,
    #[serde(default)]
    pub providers: ProviderPolicy,
    #[serde(default)]
    #[schemars(with = "std::collections::BTreeMap<String, SecretDecl>")]
    pub secrets: IndexMap<String, SecretDecl>,
    #[serde(default)]
    #[schemars(with = "std::collections::BTreeMap<String, McpAllow>")]
    pub mcp: IndexMap<String, McpAllow>,
}

/// Generate JSON Schema for `Manifest` so editors can validate `manifest.yaml`.
pub fn generate_manifest_schema() -> serde_json::Value {
    let schema = schemars::schema_for!(Manifest);
    serde_json::to_value(schema).expect("schemars schema serialization cannot fail")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_manifest_schema_matches_generator() {
        let generated = serde_json::to_string_pretty(&generate_manifest_schema()).unwrap() + "\n";
        let committed = include_str!("../../../schema/manifest.schema.json").replace("\r\n", "\n");
        assert_eq!(committed, generated);
    }
}
