use std::{sync::Arc, time::Duration};

use anyhow::Context;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderValue, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use serde::Serialize;
use sqlx::{PgPool, postgres::PgPoolOptions};
use time::format_description::well_known::Rfc3339;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use uuid::Uuid;

use crate::{
    CreateOrderRequest,
    error::{AppError, AppResult},
    store::{OrderRecord, get_order_by_id, insert_order_with_outbox},
};

struct AppState {
    write_pool: PgPool,
    read_pool: PgPool,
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
    let read_url = std::env::var("DATABASE_READ_URL").context("DATABASE_READ_URL is not set")?;
    let state = Arc::new(AppState {
        write_pool: connect_pool(&write_url).await?,
        read_pool: connect_pool(&read_url).await?,
    });
    let orders = Router::new()
        .route("/", post(create))
        .route("/{id}", get(detail));

    Ok(Router::new()
        .nest("/api/orders", orders)
        .with_state(state)
        .layer(cors_layer()?))
}

async fn connect_pool(url: &str) -> anyhow::Result<PgPool> {
    PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(3))
        .connect(url)
        .await
        .context("failed to connect postgres")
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
        .allow_headers(Any))
}

async fn create(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<CreateOrderRequest>,
) -> AppResult<impl IntoResponse> {
    let order = insert_order_with_outbox(&state.write_pool, &payload.validate()?).await?;
    Ok((StatusCode::CREATED, Json(to_response(order)?)))
}

async fn detail(
    State(state): State<Arc<AppState>>,
    Path(order_id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    let order = get_order_by_id(&state.read_pool, order_id)
        .await?
        .ok_or_else(|| AppError::new("Order not found").with_status(StatusCode::NOT_FOUND))?;
    Ok((StatusCode::OK, Json(to_response(order)?)))
}

fn to_response(order: OrderRecord) -> AppResult<OrderResponse> {
    Ok(OrderResponse {
        id: order.id,
        sku: order.sku,
        quantity: order.quantity,
        status: OrderStatusView {
            code: order.status.code(),
            label: order.status.as_str().to_string(),
        },
        failure_reason: order.failure_reason,
        created_at_utc: order
            .created_at_utc
            .format(&Rfc3339)
            .map_err(anyhow::Error::from)?,
        updated_at_utc: order
            .updated_at_utc
            .format(&Rfc3339)
            .map_err(anyhow::Error::from)?,
    })
}
