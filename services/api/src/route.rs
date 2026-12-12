use std::sync::Arc;

use axes_service_runtime::{
    auth::{Claims, Keys},
    observability,
};
use axum::Extension;
use axum::{
    Json, Router,
    extract::Request,
    http::{HeaderValue, StatusCode},
    middleware,
    middleware::Next,
    response::{IntoResponse, Response},
    routing::*,
};
use redis::aio::ConnectionManager;
use serde_json::json;
use sqlx::postgres::PgPool;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

use crate::{db::connect_pool, handlers::*, *};

pub struct AppState {
    pub write_pool: PgPool,
    pub read_pool: PgPool,
    pub redis: ConnectionManager,
    pub chat_service: Arc<chat::ChatState>,
}

pub async fn route() -> Result<Router, anyhow::Error> {
    let cfg = config::AppConfig::new()?;
    let keys = Keys::from_env()?;
    let users = auth::demo_users()?;
    let allow_origin = match std::env::var("CORS_ALLOWED_ORIGIN") {
        Ok(origin) => origin,
        Err(std::env::VarError::NotPresent) => "*".to_string(),
        Err(error) => return Err(error.into()),
    };

    // set up connection pool
    let write_pool = connect_pool(&cfg.pg.write_url, "write").await?;
    let read_pool = connect_pool(&cfg.pg.read_url, "read").await?;
    let redis =
        redis::Client::open(cfg.redis.url)?.get_connection_manager_lazy(Default::default())?;

    // app init
    Ok(Router::new()
        .route("/", get(index))
        .route("/ready", get(ready))
        .nest("/api/users", user_router())
        .nest("/api/auth", auth_router(users))
        .nest("/api/bakery", bakery_router())
        .nest("/api/hot", hot_router())
        .nest("/api/chat", chat_router())
        .fallback(global_404)
        .layer(middleware::from_fn(global_405))
        .with_state(Arc::new(AppState {
            write_pool,
            read_pool,
            redis,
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
        .layer(Extension(keys))
        .layer(middleware::from_fn(observability::http_observability)))
}

async fn ready(axum::extract::State(state): axum::extract::State<Arc<AppState>>) -> StatusCode {
    for pool in [&state.write_pool, &state.read_pool] {
        if sqlx::query("SELECT id FROM bakery LIMIT 0")
            .execute(pool)
            .await
            .is_err()
        {
            return StatusCode::SERVICE_UNAVAILABLE;
        }
    }
    StatusCode::NO_CONTENT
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
        .allow_headers(Any)
        .expose_headers([axum::http::HeaderName::from_static("x-trace-id")]))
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

fn auth_router(users: auth::DemoUsers) -> Router<Arc<AppState>> {
    let router = Router::new().route("/protected", get(auth::protected));
    if users.is_empty() {
        router
    } else {
        router.route("/login", post(auth::login).layer(Extension(Arc::new(users))))
    }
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
        .route(
            "/{item_id}/incr",
            post(stat::hot::incr_hot_score).layer(middleware::from_extractor::<Claims>()),
        )
        .route("/top", get(stat::hot::hot_top))
        .route("/stock/{item_id}/claim", post(stat::hot::claim_stock))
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
