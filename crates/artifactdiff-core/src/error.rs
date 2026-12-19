use thiserror::Error;

use crate::budget::BudgetExceeded;

/// Errors that can occur during artifact inspection or comparison.
#[derive(Debug, Error)]
pub enum CompareError {
    #[error("I/O error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("resource budget exceeded: {0}")]
    BudgetExceeded(#[from] BudgetExceeded),
    #[error("format error: {0}")]
    Format(String),
}

impl CompareError {
    /// Construct an I/O error annotated with a display path.
    pub fn io(path: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
