//! Error type for the code generator and the small artifact loader.

use std::fmt;

/// Errors returned while loading sealed artifacts and generating Rust code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodegenError {
    /// A grammar or classification construct is outside the accepted subset.
    /// The generator never emits code for these constructs.
    Unsupported { construct: String, detail: String },
    /// The input artifact is malformed or fails schema/pairing verification.
    InvalidArtifact { detail: String },
    /// An artifact file could not be read.
    Io { detail: String },
    /// JSON decoding failed.
    Json { detail: String },
}

impl CodegenError {
    pub fn unsupported(construct: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::Unsupported {
            construct: construct.into(),
            detail: detail.into(),
        }
    }

    pub fn invalid(detail: impl Into<String>) -> Self {
        Self::InvalidArtifact {
            detail: detail.into(),
        }
    }
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { construct, detail } => {
                write!(
                    f,
                    "Unsupported {{ construct: {construct:?}, detail: {detail:?} }}"
                )
            }
            Self::InvalidArtifact { detail } => write!(f, "invalid artifact: {detail}"),
            Self::Io { detail } => write!(f, "io error: {detail}"),
            Self::Json { detail } => write!(f, "json error: {detail}"),
        }
    }
}

impl std::error::Error for CodegenError {}

impl From<std::io::Error> for CodegenError {
    fn from(value: std::io::Error) -> Self {
        Self::Io {
            detail: value.to_string(),
        }
    }
}

impl From<serde_json::Error> for CodegenError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json {
            detail: value.to_string(),
        }
    }
}
