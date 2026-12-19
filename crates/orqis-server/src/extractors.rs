use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use orqis_core::CoreError;
use orqis_protocol::{ApiErrorBody, DomainError};
use serde::de::DeserializeOwned;

/// Unified HTTP error response matching FastAPI `{"detail": "..."}`.
#[derive(Debug)]
pub struct AppError(pub DomainError);

impl From<DomainError> for AppError {
    fn from(err: DomainError) -> Self {
        Self(err)
    }
}

impl From<CoreError> for AppError {
    fn from(err: CoreError) -> Self {
        Self(DomainError::from(err))
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.0.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = ApiErrorBody::from(&self.0);
        (status, Json(body)).into_response()
    }
}

pub type AppResult<T> = Result<T, AppError>;

/// JSON body extractor returning `422 Unprocessable Entity` on syntax, missing fields, or type mismatches.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(req, state).await.map_err(|e| {
            AppError(DomainError::validation(format!(
                "Invalid request body: {e}"
            )))
        })?;
        let value: T = serde_json::from_slice(&bytes)
            .map_err(|e| AppError(DomainError::validation(format!("Invalid JSON: {e}"))))?;
        Ok(Self(value))
    }
}

/// Query string extractor returning `422 Unprocessable Entity` on missing or invalid query params.
pub struct ApiQuery<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiQuery<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(val)) => Ok(Self(val)),
            Err(rej) => Err(AppError(DomainError::validation(query_rejection_text(rej)))),
        }
    }
}

fn query_rejection_text(rej: QueryRejection) -> String {
    rej.body_text()
}
