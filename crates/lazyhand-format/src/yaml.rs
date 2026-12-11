use camino::Utf8Path;
use serde::de::DeserializeOwned;

use crate::error::{FormatError, SourceLocation};

/// Parse YAML into a strongly-typed Rust structure using serde-saphyr,
/// preserving file, line, and column information on error.
pub fn parse_yaml<T: DeserializeOwned>(
    file: &Utf8Path,
    input: &str,
    line_offset: usize,
) -> Result<T, FormatError> {
    serde_saphyr::from_str::<T>(input).map_err(|err| {
        let loc = if let Some(l) = err.location() {
            let line = (l.line() as usize).saturating_add(line_offset);
            let col = l.column() as usize;
            SourceLocation::with_pos(file.to_path_buf(), line, col)
        } else {
            SourceLocation::file(file.to_path_buf())
        };
        FormatError::Yaml {
            location: loc,
            message: err.without_snippet().to_string(),
        }
    })
}
