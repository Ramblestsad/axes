use axum::http::StatusCode;
use serde_json::json;

use crate::handlers::stat::hot::{
    ClaimStockResult, HotTopQuery, IncrHotRequest, build_hot_top_items, claim_status_code,
    redis_hot_key, redis_stock_key, redis_stock_users_key, sanitized_top_limit,
};

#[test]
fn incr_hot_request_uses_defaults() {
    let payload: IncrHotRequest =
        serde_json::from_value(json!({})).expect("incr hot request should deserialize");

    assert_eq!(payload.delta, 1.0);
    assert!(serde_json::from_value::<IncrHotRequest>(json!({"ttl_seconds":0})).is_err());
}

#[test]
fn hot_top_query_uses_default_limit() {
    let query: HotTopQuery =
        serde_json::from_value(json!({})).expect("hot top query should deserialize");

    assert_eq!(query.limit, 10);
}

#[test]
fn claim_status_code_matches_result_shape() {
    assert_eq!(
        claim_status_code(&ClaimStockResult {
            applied: true,
            duplicate: false,
            remaining_stock: 3,
        }),
        StatusCode::OK
    );
    assert_eq!(
        claim_status_code(&ClaimStockResult {
            applied: false,
            duplicate: true,
            remaining_stock: 3,
        }),
        StatusCode::CONFLICT
    );
    assert_eq!(
        claim_status_code(&ClaimStockResult {
            applied: false,
            duplicate: false,
            remaining_stock: 0,
        }),
        StatusCode::BAD_REQUEST
    );
}

#[test]
fn redis_keys_follow_demo_naming() {
    assert_eq!(redis_hot_key(), "demo:hot:zset");
    assert_eq!(redis_stock_key(42), "demo:claims:42");
    assert_eq!(redis_stock_users_key(42), "demo:claims:users:42");
}

#[test]
fn build_hot_top_items_parses_numeric_members() {
    let items = build_hot_top_items(vec![("2".to_string(), 8.5), ("7".to_string(), 3.0)])
        .expect("top items should be parsed");

    assert_eq!(items.len(), 2);
    assert_eq!(items[0].item_id, 2);
    assert_eq!(items[0].score, 8.5);
    assert_eq!(items[1].item_id, 7);
    assert_eq!(items[1].score, 3.0);
}

#[test]
fn build_hot_top_items_rejects_non_numeric_members() {
    let error = build_hot_top_items(vec![("bad-id".to_string(), 1.0)]).unwrap_err();

    assert_eq!(error.error, "Invalid hot leaderboard member");
    assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[test]
fn top_is_bounded() {
    assert_eq!(sanitized_top_limit(usize::MAX), 100);
}

#[tokio::test]
#[ignore = "requires a disposable empty AXES_TEST_REDIS_URL"]
async fn redis_claim_uses_identity_and_score_has_server_ttl() -> anyhow::Result<()> {
    use crate::{
        handlers::{
            chat::ChatState,
            stat::hot::{claim_stock, incr_hot_score},
        },
        route::AppState,
    };
    use axes_service_runtime::auth::Claims;
    use axum::{
        Json,
        extract::{Path, State},
        response::IntoResponse,
    };
    use std::sync::Arc;

    let mut redis = redis::Client::open(std::env::var("AXES_TEST_REDIS_URL")?)?
        .get_connection_manager()
        .await?;
    let size: i64 = redis::cmd("DBSIZE").query_async(&mut redis).await?;
    anyhow::ensure!(size == 0, "use an empty test Redis database");
    let pool = sqlx::PgPool::connect_lazy("postgresql://localhost/unused")?;
    let state = Arc::new(AppState {
        read_pool: pool.clone(),
        write_pool: pool,
        redis: redis.clone(),
        chat_service: Arc::new(ChatState::default()),
    });
    let claim =
        |id: &str| claim_stock(State(state.clone()), Path(42), Claims { sub: id.into(), exp: 1 });
    assert_eq!(claim("alice").await?.into_response().status(), 400);
    redis::cmd("SET")
        .arg(redis_stock_key(42))
        .arg(1)
        .query_async::<()>(&mut redis)
        .await?;
    assert_eq!(claim("alice").await?.into_response().status(), 200);
    assert_eq!(claim("alice").await?.into_response().status(), 409);
    assert_eq!(claim("bob").await?.into_response().status(), 400);
    assert_eq!(
        incr_hot_score(State(state), Path(42), Json(IncrHotRequest { delta: 2.0 }))
            .await?
            .into_response()
            .status(),
        200
    );
    let ttl: i64 = redis::cmd("TTL")
        .arg(redis_hot_key())
        .query_async(&mut redis)
        .await?;
    assert!((604790..=604800).contains(&ttl));
    Ok(())
}
