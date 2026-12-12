use crate::error::{AppError, AppResult};
use axes_service_runtime::auth::{Claims, Keys};
use axum::{Extension, Json, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

pub type DemoUsers = HashMap<String, String>;

pub fn demo_users() -> anyhow::Result<DemoUsers> {
    let Ok(raw) = std::env::var("AXES_DEMO_USERS") else { return Ok(DemoUsers::new()) };
    anyhow::ensure!(
        std::env::var("ENVIRONMENT").as_deref() == Ok("development"),
        "demo users require ENVIRONMENT=development"
    );
    let users: DemoUsers = serde_json::from_str(&raw)?;
    anyhow::ensure!(
        users
            .iter()
            .all(|(id, pw)| !id.trim().is_empty() && !pw.trim().is_empty()),
        "empty demo credential"
    );
    Ok(users)
}

#[derive(Deserialize)]
pub struct Login {
    client_id: String,
    client_secret: String,
}

pub async fn login(
    Extension(keys): Extension<Arc<Keys>>,
    Extension(users): Extension<Arc<DemoUsers>>,
    Json(payload): Json<Login>,
) -> AppResult<Json<Value>> {
    if users.get(&payload.client_id) != Some(&payload.client_secret) {
        return Err(AppError::new("Wrong credentials").with_status(StatusCode::UNAUTHORIZED));
    }
    let token = keys.issue(payload.client_id)?;
    Ok(Json(json!({"access_token":token,"token_type":"Bearer"})))
}

pub async fn protected(claims: Claims) -> Json<Claims> {
    Json(claims)
}
