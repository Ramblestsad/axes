use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use tracing::error;

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, thiserror::Error, Serialize)]
#[error("{error}")]
pub struct AppError {
    pub error: String,
    #[serde(skip)]
    pub status: StatusCode,
}

impl AppError {
    pub fn new(error: &str) -> Self {
        Self { error: error.to_string(), status: StatusCode::BAD_REQUEST }
    }

    pub fn with_status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }
}

impl From<anyhow::Error> for AppError {
    fn from(error: anyhow::Error) -> Self {
        error!(error = ?error, "application error");
        Self::new("Internal server error").with_status(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl From<sqlx::Error> for AppError {
    fn from(error: sqlx::Error) -> Self {
        error!(error = %error, "database error");
        Self::new("Internal server error").with_status(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status;
        let mut response = axum::Json(self).into_response();
        *response.status_mut() = status;
        response
    }
}
