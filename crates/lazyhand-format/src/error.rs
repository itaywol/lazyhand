use camino::Utf8PathBuf;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLocation {
    pub file: Utf8PathBuf,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl SourceLocation {
    pub fn file(file: impl Into<Utf8PathBuf>) -> Self {
        Self {
            file: file.into(),
            line: None,
            column: None,
        }
    }

    pub fn with_pos(file: impl Into<Utf8PathBuf>, line: usize, column: usize) -> Self {
        Self {
            file: file.into(),
            line: Some(line),
            column: Some(column),
        }
    }
}

impl std::fmt::Display for SourceLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.file)?;
        if let Some(line) = self.line {
            write!(f, ":{}", line)?;
            if let Some(col) = self.column {
                write!(f, ":{}", col)?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum FormatError {
    #[error("{location}: IO error: {source}")]
    Io {
        location: SourceLocation,
        #[source]
        source: std::io::Error,
    },

    #[error("{location}: YAML error: {message}")]
    Yaml {
        location: SourceLocation,
        message: String,
    },

    #[error("{location}: invalid prompt front matter: {message}")]
    PromptFrontMatter {
        location: SourceLocation,
        message: String,
    },

    #[error("{location}: validation error: {message}")]
    Validation {
        location: SourceLocation,
        message: String,
    },

    #[error(
        "config override error on `{field}`: Lua cannot widen configured value `{configured}` to `{lua_value}` ({reason})"
    )]
    ConfigLoosening {
        field: String,
        configured: String,
        lua_value: String,
        reason: String,
    },
}

impl FormatError {
    pub fn location(&self) -> Option<&SourceLocation> {
        match self {
            FormatError::Io { location, .. }
            | FormatError::Yaml { location, .. }
            | FormatError::PromptFrontMatter { location, .. }
            | FormatError::Validation { location, .. } => Some(location),
            FormatError::ConfigLoosening { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticLevel {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub level: DiagnosticLevel,
    pub location: SourceLocation,
    pub code: String,
    pub message: String,
}

impl Diagnostic {
    pub fn error(
        location: SourceLocation,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            level: DiagnosticLevel::Error,
            location,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn warning(
        location: SourceLocation,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            level: DiagnosticLevel::Warning,
            location,
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lvl = match self.level {
            DiagnosticLevel::Error => "error",
            DiagnosticLevel::Warning => "warning",
        };
        write!(
            f,
            "{}[{}] {}: {}",
            lvl, self.code, self.location, self.message
        )
    }
}
