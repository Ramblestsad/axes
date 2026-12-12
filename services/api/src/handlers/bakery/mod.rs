use axum::{
    extract::{Json, Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::{
    error::{AppError, AppResult},
    route::AppState,
};

#[derive(Debug, Deserialize)]
pub struct CursorParams {
    pub after: Option<i32>,
    pub size: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Bakery {
    pub id: i32,
    pub name: String,
    pub profit_margin: f64,
}

#[derive(Debug, Serialize)]
pub struct CursorPage {
    pub data: Vec<Bakery>,
    pub after: Option<i32>,
    pub size: u64,
    pub next_cursor: Option<i32>,
    pub has_more: bool,
}

pub async fn list_by_cursor(
    State(state): State<Arc<AppState>>,
    Query(params): Query<CursorParams>,
) -> AppResult<impl IntoResponse> {
    let size = sanitized_cursor_page_size(params.size);
    let limit = size as i64 + 1;
    let bakeries = sqlx::query_as!(
        Bakery,
        r#"
        SELECT id, name, profit_margin
        FROM bakery
        WHERE ($1::INT4 IS NULL OR id > $1)
        ORDER BY id
        LIMIT $2
        "#,
        params.after,
        limit
    )
    .fetch_all(&state.read_pool)
    .await?;

    Ok((StatusCode::OK, Json(build_cursor_page(bakeries, params.after, size))))
}

pub async fn detail(
    State(state): State<Arc<AppState>>,
    Path(bid): Path<i32>,
) -> AppResult<impl IntoResponse> {
    let bakery =
        sqlx::query_as!(Bakery, r#"SELECT id, name, profit_margin FROM bakery WHERE id = $1"#, bid)
            .fetch_optional(&state.read_pool)
            .await?;

    bakery
        .map(Json)
        .ok_or_else(|| AppError::new("Bakery not found").with_status(StatusCode::NOT_FOUND))
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<CreateDto>,
) -> AppResult<impl IntoResponse> {
    sqlx::query!(
        r#"INSERT INTO bakery (name, profit_margin) VALUES ($1, $2)"#,
        payload.name,
        payload.profit_margin
    )
    .execute(&state.write_pool)
    .await?;

    Ok(StatusCode::CREATED)
}

#[derive(Deserialize)]
pub struct CreateDto {
    name: String,
    profit_margin: f64,
}

pub async fn update(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<UpdateDto>,
) -> AppResult<impl IntoResponse> {
    let result = sqlx::query!(
        r#"UPDATE bakery SET name = $1, profit_margin = $2 WHERE id = $3"#,
        payload.name,
        payload.profit_margin,
        payload.id
    )
    .execute(&state.write_pool)
    .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::new("Bakery not found").with_status(StatusCode::NOT_FOUND));
    }
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
pub struct UpdateDto {
    id: i32,
    name: String,
    profit_margin: f64,
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<DeleteDto>,
) -> AppResult<impl IntoResponse> {
    sqlx::query!(r#"DELETE FROM bakery WHERE id = $1"#, payload.id)
        .execute(&state.write_pool)
        .await?;

    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
pub struct DeleteDto {
    id: i32,
}

pub(crate) fn sanitized_cursor_page_size(size: Option<u64>) -> u64 {
    match size {
        Some(0) | None => 10,
        Some(size) => size.min(100),
    }
}

pub(crate) fn build_cursor_page(
    mut bakeries: Vec<Bakery>,
    after: Option<i32>,
    size: u64,
) -> CursorPage {
    // Fetch one extra row so the handler can report whether another page exists.
    let page_size = usize::try_from(size).unwrap_or(usize::MAX);
    let has_more = bakeries.len() > page_size;
    if has_more {
        bakeries.truncate(page_size);
    }

    let next_cursor = if has_more { bakeries.last().map(|bakery| bakery.id) } else { None };

    CursorPage { data: bakeries, after, size, next_cursor, has_more }
}
