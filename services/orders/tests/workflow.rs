//! Explicitly run against a disposable empty test database and local Kafka.
use axes_contracts::{Event, InventoryCommand, InventoryResult};
use axes_inventory::store::handle_command;
use axes_orders::{
    api,
    store::{apply_inventory_result_message, cancel_expired},
};
use axes_service_runtime::{
    auth::Keys,
    messaging::{Domain, KafkaSettings, Outcome, claim_batch, connect, defer, run_worker},
    observability::init_observability,
};
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use rdkafka::{
    ClientConfig,
    producer::{FutureProducer, FutureRecord},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{env, time::Duration};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

const TRACE: &str = "11111111111111111111111111111111";

async fn order(app: &axum::Router, token: &str, key: Uuid, sku: &str) -> (StatusCode, Value) {
    let req = Request::post("/api/orders")
        .header("Authorization", format!("Bearer {token}"))
        .header("Idempotency-Key", key.to_string())
        .header("traceparent", format!("00-{TRACE}-2222222222222222-01"))
        .header("Content-Type", "application/json")
        .body(Body::from(json!({"sku":sku,"quantity":1}).to_string()))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    assert_eq!(response.headers()["x-trace-id"], TRACE);
    let status = response.status();
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn stock(pool: &PgPool, sku: &str) -> i32 {
    sqlx::query_scalar("SELECT available FROM stocks WHERE sku=$1")
        .bind(sku)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn command(pool: &PgPool, id: Uuid, action: &str) -> Event<InventoryCommand> {
    let payload: String = sqlx::query_scalar(
        "SELECT payload FROM outbox WHERE order_id=$1 AND payload::jsonb->>'action'=$2",
    )
    .bind(id)
    .bind(action)
    .fetch_one(pool)
    .await
    .unwrap();
    serde_json::from_str(&payload).unwrap()
}

async fn expire(pool: &PgPool, id: Uuid) {
    sqlx::query("UPDATE orders SET expires_at=now()-interval '1 second' WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    cancel_expired(pool).await.unwrap();
}

#[tokio::test]
#[ignore = "requires an empty AXES_TEST_DATABASE_URL and AXES_TEST_KAFKA_BROKERS"]
async fn workflow() -> anyhow::Result<()> {
    let url = env::var("AXES_TEST_DATABASE_URL")?;
    let kafka = KafkaSettings {
        brokers: env::var("AXES_TEST_KAFKA_BROKERS")?,
        commands: format!("test.commands.{}", Uuid::new_v4()),
        results: format!("test.results.{}", Uuid::new_v4()),
    };
    let guard = init_observability("workflow-test");
    let setup = PgPool::connect(&url).await?;
    let db: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&setup)
        .await?;
    anyhow::ensure!(db.ends_with("_test"), "use a disposable database ending in _test");
    sqlx::raw_sql(include_str!("../../../sql/schema.sql"))
        .execute(&setup)
        .await?;
    let orders = connect(&url, Domain::Orders).await?;
    let inv = connect(&url, Domain::Inventory).await?;
    let empty: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM orders) AND NOT EXISTS(SELECT FROM inventory.stocks)
            AND NOT EXISTS(SELECT FROM inventory.outbox) AND NOT EXISTS(SELECT FROM ordering.outbox)",
    )
    .fetch_one(&orders)
    .await?;
    anyhow::ensure!(empty, "use an empty disposable test database");
    sqlx::query("INSERT INTO stocks VALUES ('LAST',1),('EXP',1),('LIVE',1)")
        .execute(&inv)
        .await?;
    let keys = Keys::new(&Uuid::new_v4().to_string())?;
    let alice = keys.issue("alice".into())?;
    let bob = keys.issue("bob".into())?;
    let app = api::app(orders.clone(), keys, 300);
    let key = Uuid::new_v4();
    assert_eq!(order(&app, "bad", key, "LAST").await.0, 401);
    let (a, b) = tokio::join!(order(&app, &alice, key, " LAST "), order(&app, &alice, key, "LAST"));
    assert!(matches!((a.0.as_u16(), b.0.as_u16()), (201, 200) | (200, 201)), "{a:?} {b:?}");
    assert_eq!(a.1["id"], b.1["id"]);
    assert_eq!(order(&app, &alice, key, "OTHER").await.0, 409);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox")
        .fetch_one(&orders)
        .await?;
    assert_eq!(count, 1);
    let id: Uuid = serde_json::from_value(a.1["id"].clone())?;
    let detail = app
        .clone()
        .oneshot(
            Request::get(format!("/api/orders/{id}"))
                .header("Authorization", format!("Bearer {bob}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(detail.status(), 404);
    let other = order(&app, &bob, key, "LAST").await;
    assert_eq!(other.0, 201);
    let first = command(&orders, id, "Reserve").await;
    let second = command(&orders, serde_json::from_value(other.1["id"].clone())?, "Reserve").await;
    let (r1, r2) = tokio::join!(handle_command(&inv, &first), handle_command(&inv, &second));
    assert_eq!((r1?, r2?), (Outcome::Applied, Outcome::Applied));
    assert_eq!(handle_command(&inv, &first).await?, Outcome::Duplicate);
    assert_eq!(stock(&inv, "LAST").await, 0);
    let results: Vec<String> = sqlx::query_scalar("SELECT payload FROM outbox")
        .fetch_all(&inv)
        .await?;
    assert_eq!(results.len(), 2);
    let mut confirmed = 0;
    for payload in results {
        let mut event: Event<InventoryResult> = serde_json::from_str(&payload)?;
        confirmed += usize::from(event.action == InventoryResult::Reserved);
        assert_eq!(apply_inventory_result_message(&orders, &event).await?, Outcome::Applied);
        assert_eq!(apply_inventory_result_message(&orders, &event).await?, Outcome::Duplicate);
        event.message_id = Uuid::new_v4();
        event.action = match event.action {
            InventoryResult::Reserved => InventoryResult::InsufficientStock,
            _ => InventoryResult::Reserved,
        };
        assert!(matches!(
            apply_inventory_result_message(&orders, &event).await?,
            Outcome::Invalid(_)
        ));
    }
    assert_eq!(confirmed, 1);
    for release_first in [false, true] {
        let (_, body) = order(&app, &alice, Uuid::new_v4(), "EXP").await;
        let id = serde_json::from_value(body["id"].clone())?;
        let reserve = command(&orders, id, "Reserve").await;
        if !release_first {
            handle_command(&inv, &reserve).await?;
            assert_eq!(stock(&inv, "EXP").await, 0);
        }
        expire(&orders, id).await;
        let mut release = command(&orders, id, "Release").await;
        handle_command(&inv, &release).await?;
        release.message_id = Uuid::new_v4();
        assert_eq!(handle_command(&inv, &release).await?, Outcome::Duplicate);
        assert_eq!(handle_command(&inv, &reserve).await?, Outcome::Duplicate);
        let late = Event {
            order_id: id,
            message_id: Uuid::new_v4(),
            sku: "EXP".into(),
            quantity: 1,
            action: InventoryResult::Reserved,
        };
        assert_eq!(apply_inventory_result_message(&orders, &late).await?, Outcome::Duplicate);
        assert_eq!(stock(&inv, "EXP").await, 1);
        let status: String = sqlx::query_scalar("SELECT status FROM orders WHERE id=$1")
            .bind(id)
            .fetch_one(&orders)
            .await?;
        assert_eq!(status, "Cancelled");
    }

    // A result can arrive after expiry but before the next scan.
    let (_, body) = order(&app, &alice, Uuid::new_v4(), "EXP").await;
    let id: Uuid = serde_json::from_value(body["id"].clone())?;
    sqlx::query("UPDATE orders SET expires_at=now() WHERE id=$1")
        .bind(id)
        .execute(&orders)
        .await?;
    let event = Event {
        order_id: id,
        message_id: Uuid::new_v4(),
        sku: "EXP".to_owned(),
        quantity: 1,
        action: InventoryResult::Reserved,
    };
    apply_inventory_result_message(&orders, &event).await?;
    assert_eq!(command(&orders, id, "Release").await.order_id, id);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM orders WHERE id=$1")
            .bind(id)
            .fetch_one(&orders)
            .await?,
        "Cancelled"
    );
    for pool in [&inv, &orders] {
        sqlx::query("UPDATE outbox SET published_at=now()")
            .execute(pool)
            .await?;
    }

    // Model 50 failed sends. The next batch must include the untouched tail.
    sqlx::query(
        "INSERT INTO outbox(message_id,order_id,payload)
        SELECT gen_random_uuid(),gen_random_uuid(),'{}' FROM generate_series(1,51)",
    )
    .execute(&orders)
    .await?;
    let batch = claim_batch(&orders).await?;
    assert_eq!(batch.len(), 50);
    for msg in batch {
        defer(&orders, msg.id, "test").await?;
    }
    assert_eq!(claim_batch(&orders).await?.len(), 1);
    sqlx::query("UPDATE outbox SET published_at=now() WHERE published_at IS NULL")
        .execute(&orders)
        .await?;

    // Exercise actual Kafka including one bad message before a good order.
    let token = CancellationToken::new();
    let producer: FutureProducer = ClientConfig::new()
        .set("bootstrap.servers", &kafka.brokers)
        .create()?;
    let scenario = async {
        producer
            .send(
                FutureRecord::to(&kafka.commands)
                    .payload("bad json")
                    .key("invalid"),
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        let (status, body) = order(&app, &alice, Uuid::new_v4(), "LIVE").await;
        assert_eq!(status, 201);
        let id: Uuid = serde_json::from_value(body["id"].clone())?;
        loop {
            let status: String = sqlx::query_scalar("SELECT status FROM orders WHERE id=$1")
                .bind(id)
                .fetch_one(&orders)
                .await?;
            let failed: i64 =
                sqlx::query_scalar("SELECT count(*) FROM dead_letters WHERE topic=$1")
                    .bind(&kafka.commands)
                    .fetch_one(&inv)
                    .await?;
            if status == "Confirmed" && failed == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(stock(&inv, "LIVE").await, 0);
        let parent: String = sqlx::query_scalar("SELECT traceparent FROM outbox WHERE order_id=$1")
            .bind(id)
            .fetch_one(&inv)
            .await?;
        assert!(parent.contains(TRACE));
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        result = run_worker(&orders, Domain::Orders, &kafka, &token, apply_inventory_result_message) => panic!("{result:?}"),
        result = run_worker(&inv, Domain::Inventory, &kafka, &token, handle_command) => panic!("{result:?}"),
        result = tokio::time::timeout(Duration::from_secs(45), scenario) => result??,
    }
    guard.shutdown()
}
