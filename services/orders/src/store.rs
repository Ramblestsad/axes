use anyhow::Context;
use axes_contracts::{InventoryResultEvent, ORDER_CREATED_EVENT_TYPE, OrderCreatedEvent};
use axes_service_runtime::OutboxMessage;
use sqlx::{PgPool, Row};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    CreateOrderRequest, ORDERS_WORKER_CONSUMER, OrderStatus, apply_inventory_result, utc_now,
};

const OUTBOX_LOCK_SECONDS: i64 = 300;

#[derive(Debug, Clone)]
pub struct OrderRecord {
    pub id: Uuid,
    pub sku: String,
    pub quantity: i32,
    pub status: OrderStatus,
    pub failure_reason: Option<String>,
    pub created_at_utc: OffsetDateTime,
    pub updated_at_utc: OffsetDateTime,
}

pub async fn insert_order_with_outbox(
    pool: &PgPool,
    payload: &CreateOrderRequest,
) -> anyhow::Result<OrderRecord> {
    let mut tx = pool.begin().await?;
    let now = utc_now();
    let order_id = Uuid::new_v4();
    let event = OrderCreatedEvent {
        message_id: Uuid::new_v4(),
        correlation_id: order_id,
        order_id,
        sku: payload.sku.clone(),
        quantity: payload.quantity,
        occurred_on_utc: now.format(&Rfc3339)?,
    };

    sqlx::query(
        r#"INSERT INTO "orders"
            ("Id", "Sku", "Quantity", "SimulateInventoryFailure", "Status", "FailureReason", "CreatedAtUtc", "UpdatedAtUtc")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"#,
    )
    .bind(order_id)
    .bind(&payload.sku)
    .bind(payload.quantity)
    .bind(false)
    .bind(OrderStatus::Pending.code())
    .bind(Option::<String>::None)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"INSERT INTO "order_outbox_messages"
            ("MessageId", "CorrelationId", "EventType", "Payload", "OccurredOnUtc", "PublishedOnUtc", "RetryCount", "LastError")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"#,
    )
    .bind(event.message_id)
    .bind(event.correlation_id)
    .bind(ORDER_CREATED_EVENT_TYPE)
    .bind(serde_json::to_string(&event)?)
    .bind(now)
    .bind(Option::<OffsetDateTime>::None)
    .bind(0_i32)
    .bind(Option::<String>::None)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(OrderRecord {
        id: order_id,
        sku: payload.sku.clone(),
        quantity: payload.quantity,
        status: OrderStatus::Pending,
        failure_reason: None,
        created_at_utc: now,
        updated_at_utc: now,
    })
}

pub async fn get_order_by_id(pool: &PgPool, order_id: Uuid) -> anyhow::Result<Option<OrderRecord>> {
    sqlx::query(
        r#"SELECT "Id" AS id, "Sku" AS sku, "Quantity" AS quantity, "Status" AS status,
                  "FailureReason" AS failure_reason, "CreatedAtUtc" AS created_at_utc,
                  "UpdatedAtUtc" AS updated_at_utc
           FROM "orders" WHERE "Id" = $1"#,
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await?
    .map(map_order_row)
    .transpose()
}

pub async fn list_unpublished_order_outbox(
    pool: &PgPool,
    limit: i64,
) -> anyhow::Result<Vec<OutboxMessage>> {
    let rows = sqlx::query(
        r#"WITH picked AS (
               SELECT "Id" FROM "order_outbox_messages"
               WHERE "PublishedOnUtc" IS NULL
                 AND ("LockedUntilUtc" IS NULL OR "LockedUntilUtc" <= now())
               ORDER BY "Id" LIMIT $1 FOR UPDATE SKIP LOCKED
           )
           UPDATE "order_outbox_messages" AS outbox
           SET "LockedUntilUtc" = now() + ($2 * INTERVAL '1 second')
           FROM picked WHERE outbox."Id" = picked."Id"
           RETURNING outbox."Id" AS id, outbox."MessageId" AS message_id,
                     outbox."Payload" AS payload"#,
    )
    .bind(limit)
    .bind(OUTBOX_LOCK_SECONDS)
    .fetch_all(pool)
    .await?;

    rows.into_iter()
        .map(|row| {
            Ok(OutboxMessage {
                id: row.try_get("id")?,
                message_id: row.try_get("message_id")?,
                payload: row.try_get("payload")?,
            })
        })
        .collect()
}

pub async fn mark_order_outbox_published(pool: &PgPool, id: i64) -> anyhow::Result<()> {
    sqlx::query(
        r#"UPDATE "order_outbox_messages"
           SET "PublishedOnUtc" = $2, "LockedUntilUtc" = NULL, "LastError" = NULL
           WHERE "Id" = $1"#,
    )
    .bind(id)
    .bind(utc_now())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_order_outbox_failed(pool: &PgPool, id: i64, error: &str) -> anyhow::Result<()> {
    sqlx::query(
        r#"UPDATE "order_outbox_messages"
           SET "RetryCount" = "RetryCount" + 1, "LockedUntilUtc" = NULL, "LastError" = $2
           WHERE "Id" = $1"#,
    )
    .bind(id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn apply_inventory_result_message(
    pool: &PgPool,
    event: &InventoryResultEvent,
) -> anyhow::Result<bool> {
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        r#"INSERT INTO "order_inbox_messages" ("MessageId", "Consumer", "ProcessedAtUtc")
           VALUES ($1, $2, $3)
           ON CONFLICT ("MessageId", "Consumer") DO NOTHING"#,
    )
    .bind(event.message_id)
    .bind(ORDERS_WORKER_CONSUMER)
    .bind(utc_now())
    .execute(&mut *tx)
    .await?;

    if inserted.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    let applied = apply_inventory_result(event.success, event.reason.clone());
    let rows = sqlx::query(
        r#"UPDATE "orders"
           SET "Status" = $2, "FailureReason" = $3, "UpdatedAtUtc" = $4
           WHERE "Id" = $1"#,
    )
    .bind(event.order_id)
    .bind(applied.status.code())
    .bind(applied.failure_reason)
    .bind(utc_now())
    .execute(&mut *tx)
    .await?;
    anyhow::ensure!(rows.rows_affected() == 1, "order {} not found", event.order_id);

    tx.commit().await?;
    Ok(true)
}

fn map_order_row(row: sqlx::postgres::PgRow) -> anyhow::Result<OrderRecord> {
    let status: i32 = row
        .try_get("status")
        .context("failed to decode order status")?;

    Ok(OrderRecord {
        id: row.try_get("id").context("failed to decode order id")?,
        sku: row.try_get("sku").context("failed to decode order sku")?,
        quantity: row
            .try_get("quantity")
            .context("failed to decode order quantity")?,
        status: OrderStatus::try_from(status)?,
        failure_reason: row
            .try_get("failure_reason")
            .context("failed to decode order failure reason")?,
        created_at_utc: row
            .try_get("created_at_utc")
            .context("failed to decode order created time")?,
        updated_at_utc: row
            .try_get("updated_at_utc")
            .context("failed to decode order updated time")?,
    })
}
