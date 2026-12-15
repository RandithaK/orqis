use serde::{Deserialize, Serialize};
use thiserror::Error;

/// HTTP/domain error classification preserving FastAPI parity:
/// - `422`: JSON syntax, missing required fields, wrong field types, or schema/range bound violations
/// - `400`: Semantic/domain validation inside handlers
/// - `403`: Missing `X-Orqis-Client` or path outside connected workspace roots
/// - `404`: Resource not found
/// - `409`: Busy/conflict state
/// - `500`: Provider or unexpected internal failure
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Validation422,
    BadRequest400,
    Forbidden403,
    NotFound404,
    Conflict409,
    Internal500,
}

impl ErrorKind {
    pub const fn status_code(self) -> u16 {
        match self {
            Self::Validation422 => 422,
            Self::BadRequest400 => 400,
            Self::Forbidden403 => 403,
            Self::NotFound404 => 404,
            Self::Conflict409 => 409,
            Self::Internal500 => 500,
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{detail}")]
pub struct DomainError {
    pub kind: ErrorKind,
    pub detail: String,
}

impl DomainError {
    pub fn new(kind: ErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    pub fn validation(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::Validation422, detail)
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::BadRequest400, detail)
    }

    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::Forbidden403, detail)
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound404, detail)
    }

    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::Conflict409, detail)
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal500, detail)
    }

    pub const fn status_code(&self) -> u16 {
        self.kind.status_code()
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// Standard FastAPI-compatible JSON error body: `{"detail": "..."}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiErrorBody {
    pub detail: String,
}

impl From<&DomainError> for ApiErrorBody {
    fn from(err: &DomainError) -> Self {
        Self {
            detail: err.detail.clone(),
        }
    }
}
