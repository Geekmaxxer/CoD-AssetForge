use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Structured error type for all CoD-AssetForge operations.
/// Every public parser, converter, and builder returns `AfResult<T>` rather than panicking.
#[derive(Debug, Error)]
pub enum AfError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("parse error: {0}")]
    Parse(String),

    #[error("format error: {0}")]
    Format(String),

    #[error("validation error: {0}")]
    Validation(String),

    #[error("pool budget exceeded: {pool} ({used}/{limit}) - {details}")]
    BudgetExceeded {
        pool: String,
        used: u32,
        limit: u32,
        details: String,
    },

    #[error("bone limit exceeded for {asset}: {count} bones (hard limit: {limit})")]
    BoneLimitExceeded {
        asset: String,
        count: usize,
        limit: usize,
    },

    #[error("external tool error ({tool}): {message}")]
    ExternalTool { tool: String, message: String },

    #[error("verification error: {0}")]
    Verify(String),

    #[error("cache error: {0}")]
    Cache(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),
}

impl From<serde_json::Error> for AfError {
    fn from(err: serde_json::Error) -> Self {
        Self::Parse(format!("JSON error: {err}"))
    }
}

impl From<toml::de::Error> for AfError {
    fn from(err: toml::de::Error) -> Self {
        Self::Parse(format!("TOML decode error: {err}"))
    }
}

impl From<toml::ser::Error> for AfError {
    fn from(err: toml::ser::Error) -> Self {
        Self::Format(format!("TOML encode error: {err}"))
    }
}

impl AfError {
    pub fn parse(msg: impl Into<String>) -> Self {
        Self::Parse(msg.into())
    }

    pub fn format(msg: impl Into<String>) -> Self {
        Self::Format(msg.into())
    }

    pub fn validation(msg: impl Into<String>) -> Self {
        Self::Validation(msg.into())
    }

    pub fn external_tool(tool: impl Into<String>, message: impl Into<String>) -> Self {
        Self::ExternalTool {
            tool: tool.into(),
            message: message.into(),
        }
    }

    pub fn verify(msg: impl Into<String>) -> Self {
        Self::Verify(msg.into())
    }

    pub fn cache(msg: impl Into<String>) -> Self {
        Self::Cache(msg.into())
    }

    pub fn invalid_input(msg: impl Into<String>) -> Self {
        Self::InvalidInput(msg.into())
    }
}

pub type AfResult<T> = Result<T, AfError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfDiagnostic {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

impl AfDiagnostic {
    pub fn new(severity: Severity, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity,
            code: code.into(),
            message: message.into(),
            asset: None,
            context: None,
        }
    }

    pub fn with_asset(mut self, asset: impl Into<String>) -> Self {
        self.asset = Some(asset.into());
        self
    }

    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiagnosticLedger {
    pub diagnostics: Vec<AfDiagnostic>,
}

impl DiagnosticLedger {
    pub fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
        }
    }

    pub fn push(&mut self, diag: AfDiagnostic) {
        self.diagnostics.push(diag);
    }

    pub fn info(&mut self, code: impl Into<String>, message: impl Into<String>) {
        self.push(AfDiagnostic::new(Severity::Info, code, message));
    }

    pub fn warn(&mut self, code: impl Into<String>, message: impl Into<String>) {
        self.push(AfDiagnostic::new(Severity::Warning, code, message));
    }

    pub fn error(&mut self, code: impl Into<String>, message: impl Into<String>) {
        self.push(AfDiagnostic::new(Severity::Error, code, message));
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    pub fn error_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count()
    }

    pub fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .count()
    }

    pub fn info_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Info)
            .count()
    }

    pub fn merge(&mut self, other: DiagnosticLedger) {
        self.diagnostics.extend(other.diagnostics);
    }

    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }

    pub fn len(&self) -> usize {
        self.diagnostics.len()
    }

    pub fn as_slice(&self) -> &[AfDiagnostic] {
        &self.diagnostics
    }

    pub fn into_vec(self) -> Vec<AfDiagnostic> {
        self.diagnostics
    }
}
