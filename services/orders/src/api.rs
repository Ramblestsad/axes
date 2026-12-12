use axes_service_runtime::{
    auth::{Claims, Keys},
    messaging::{Domain, connect},
    observability::http_observability,
};
use std::sync::Arc;

use anyhow::Context;
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    middleware,
    response::IntoResponse,
    routing::{get, post},
};
use serde::Serialize;
use sqlx::PgPool;
use time::format_description::well_known::Rfc3339;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use uuid::Uuid;

use crate::{
    CreateOrderRequest,
    error::{AppError, AppResult},
    store::{Creation, OrderRecord, get_order_by_id, insert_order_with_outbox},
};

struct AppState {
    pool: PgPool,
    ttl_seconds: i32,
}

#[derive(Debug, Serialize)]
struct OrderStatusView {
    code: i32,
    label: String,
}

#[derive(Debug, Serialize)]
struct OrderResponse {
    id: Uuid,
    sku: String,
    quantity: i32,
    status: OrderStatusView,
    failure_reason: Option<String>,
    created_at_utc: String,
    updated_at_utc: String,
}

pub async fn router() -> anyhow::Result<Router> {
    let write_url = std::env::var("DATABASE_WRITE_URL").context("DATABASE_WRITE_URL is not set")?;
    let ttl_seconds = std::env::var("ORDER_TIMEOUT_SECONDS")
        .unwrap_or_else(|_| "300".into())
        .parse::<i32>()?;
    anyhow::ensure!(ttl_seconds > 0, "ORDER_TIMEOUT_SECONDS must be positive");
    let keys = Keys::from_env()?;
    let pool = connect(&write_url, Domain::Orders).await?;
    Ok(app(pool, keys, ttl_seconds).layer(cors_layer()?))
}

pub fn app(pool: PgPool, keys: Arc<Keys>, ttl_seconds: i32) -> Router {
    let state = Arc::new(AppState { pool, ttl_seconds });
    Router::new()
        .route("/ready", get(ready))
        .route("/api/orders", post(create))
        .route("/api/orders/{id}", get(detail))
        .with_state(state)
        .layer(Extension(keys))
        .layer(middleware::from_fn(http_observability))
}

async fn ready(State(state): State<Arc<AppState>>) -> StatusCode {
    match sqlx::query("SELECT id FROM orders LIMIT 0")
        .execute(&state.pool)
        .await
    {
        Ok(_) => StatusCode::NO_CONTENT,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn cors_layer() -> anyhow::Result<CorsLayer> {
    let configured = std::env::var("CORS_ALLOWED_ORIGIN").unwrap_or_else(|_| "*".to_string());
    let origin = if configured == "*" {
        AllowOrigin::any()
    } else {
        AllowOrigin::exact(
            configured
                .parse::<HeaderValue>()
                .context("invalid CORS_ALLOWED_ORIGIN")?,
        )
    };
    Ok(CorsLayer::new()
        .allow_origin(origin)
        .allow_methods(Any)
        .allow_headers(Any)
        .expose_headers([axum::http::HeaderName::from_static("x-trace-id")]))
}

async fn create(
    State(state): State<Arc<AppState>>,
    claims: Claims,
    headers: HeaderMap,
    Json(payload): Json<CreateOrderRequest>,
) -> AppResult<impl IntoResponse> {
    let request_id = headers
        .get("Idempotency-Key")
        .and_then(|h| h.to_str().ok())
        .and_then(|key| Uuid::parse_str(key).ok())
        .ok_or_else(|| AppError::new("Idempotency-Key must be a UUID"))?;
    let (status, order) = match insert_order_with_outbox(
        &state.pool,
        &claims.sub,
        request_id,
        &payload.validate()?,
        state.ttl_seconds,
    )
    .await?
    {
        Creation::Created(order) => (StatusCode::CREATED, order),
        Creation::Existing(order) => (StatusCode::OK, order),
        Creation::Conflict => {
            return Err(AppError::new("Idempotency-Key reused with different order")
                .with_status(StatusCode::CONFLICT));
        }
    };
    Ok((status, Json(to_response(order)?)))
}

async fn detail(
    State(state): State<Arc<AppState>>,
    claims: Claims,
    Path(order_id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    let order = get_order_by_id(&state.pool, &claims.sub, order_id)
        .await?
        .ok_or_else(|| AppError::new("Order not found").with_status(StatusCode::NOT_FOUND))?;
    Ok((StatusCode::OK, Json(to_response(order)?)))
}

fn to_response(order: OrderRecord) -> AppResult<OrderResponse> {
    Ok(OrderResponse {
        id: order.id,
        sku: order.sku,
        quantity: order.quantity,
        status: OrderStatusView { code: order.status.code(), label: format!("{:?}", order.status) },
        failure_reason: order.failure_reason,
        created_at_utc: order
            .created_at
            .format(&Rfc3339)
            .map_err(anyhow::Error::from)?,
        updated_at_utc: order
            .updated_at
            .format(&Rfc3339)
            .map_err(anyhow::Error::from)?,
    })
}
