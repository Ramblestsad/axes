use std::sync::Arc;

use ::redis::Client;
use axum::{
    Json, Router,
    extract::Request,
    http::{HeaderValue, StatusCode},
    middleware,
    middleware::Next,
    response::{IntoResponse, Response},
    routing::*,
};
use serde_json::json;
use sqlx::postgres::PgPool;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

use crate::{
    db::connect_pool,
    handlers::orders as order_handlers,
    handlers::*,
    utils::{jwt_auth::Claims, observability},
    *,
};

pub struct AppState {
    pub write_pool: PgPool,
    pub read_pool: PgPool,
    pub redis_client: Client,
    pub chat_service: Arc<chat::ChatState>,
}

pub async fn route() -> Result<Router, anyhow::Error> {
    let cfg = config::AppConfig::new()?;
    let allow_origin = match std::env::var("CORS_ALLOWED_ORIGIN") {
        Ok(origin) => origin,
        Err(std::env::VarError::NotPresent) => "*".to_string(),
        Err(error) => return Err(error.into()),
    };

    // set up connection pool
    let write_pool = connect_pool(&cfg.pg.write_url, "write").await?;
    let read_pool = connect_pool(&cfg.pg.read_url, "read").await?;
    let redis_client = Client::open(cfg.redis.url)?;

    // app init
    Ok(Router::new()
        .route("/", get(index))
        .nest("/api/users", user_router())
        .nest("/api/auth", auth_router())
        .nest("/api/bakery", bakery_router())
        .nest("/api/orders", orders_router())
        .nest("/api/hot", hot_router())
        .nest("/api/chat", chat_router())
        .fallback(global_404)
        .layer(middleware::from_fn(global_405))
        .with_state(Arc::new(AppState {
            write_pool,
            read_pool,
            redis_client,
            chat_service: Arc::new(chat::ChatState::default()),
        }))
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(|_err| {
            // _err: Box<dyn Any + Send>
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(
                    serde_json::json!( { "code": "panic", "message": "internal server error" }),
                ),
            )
                .into_response()
        })) // 将 panic 转成 500
        .layer(cors_layer(&allow_origin)?)
        .layer(middleware::from_fn(auth::auth))
        .layer(middleware::from_fn(observability::http_observability)))
}

fn cors_layer(origin: &str) -> anyhow::Result<CorsLayer> {
    let origin = if origin == "*" {
        AllowOrigin::any()
    } else {
        AllowOrigin::exact(
            origin
                .parse::<HeaderValue>()
                .map_err(|error| anyhow::anyhow!("invalid CORS_ALLOWED_ORIGIN: {error}"))?,
        )
    };

    Ok(CorsLayer::new()
        .allow_origin(origin)
        .allow_methods(Any)
        .allow_headers(Any))
}

async fn global_405(req: Request, next: Next) -> Response {
    let res = next.run(req).await;

    if res.status() == StatusCode::METHOD_NOT_ALLOWED {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            Json(json!({
                "msg": "Method Not Allowed",
                "code": 1005
            })),
        )
            .into_response();
    }

    res
}

fn user_router() -> Router<Arc<AppState>> {
    // /api/users
    Router::new()
        .route("/", get(users::list))
        .route("/{id}", get(users::detail))
        .layer(middleware::from_extractor::<Claims>()) // jwt auth middleware
}

fn auth_router() -> Router<Arc<AppState>> {
    // /api/auth
    Router::new()
        .route("/register", post(auth::register))
        .route("/login", post(auth::login))
        .route("/protected", get(auth::protected))
}

fn bakery_router() -> Router<Arc<AppState>> {
    // /api/bakery
    Router::new()
        .route("/create", post(bakery::create))
        .route("/update", post(bakery::update))
        .route("/delete", post(bakery::delete))
        .layer(middleware::from_extractor::<Claims>()) // jwt auth middleware
        .route("/", get(bakery::list_by_cursor))
        .route("/{id}", get(bakery::detail))
}

fn hot_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/{item_id}/incr", post(stat::hot::incr_hot_score))
        .route("/top", get(stat::hot::hot_top))
        .route("/stock/{item_id}/claim", post(stat::hot::claim_stock))
}

fn orders_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", post(order_handlers::create))
        .route("/{id}", get(order_handlers::detail))
}

fn chat_router() -> Router<Arc<AppState>> {
    Router::new().route("/connect", get(chat::connect))
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::Body,
        http::{HeaderValue, Method, Request, header},
        routing::get,
    };
    use tower::ServiceExt;

    use super::cors_layer;

    #[tokio::test]
    async fn cors_allows_the_configured_origin() {
        let app = Router::new()
            .route("/", get(|| async {}))
            .layer(cors_layer("https://example.com").expect("origin should be valid"));
        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/")
                    .header(header::ORIGIN, "https://example.com")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, Method::GET.as_str())
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should succeed");

        assert_eq!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static("https://example.com"))
        );
    }
}
