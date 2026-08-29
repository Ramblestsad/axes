use anyhow::Context;
use axes_contracts::{INVENTORY_RESULT_EVENT_TYPE, InventoryResultEvent, OrderCreatedEvent};
use axes_service_runtime::OutboxMessage;
use sqlx::{PgPool, Row};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{INVENTORY_WORKER_CONSUMER, determine_inventory_result};

const OUTBOX_LOCK_SECONDS: i64 = 300;

pub async fn handle_order_created_message(
    pool: &PgPool,
    event: &OrderCreatedEvent,
) -> anyhow::Result<Option<String>> {
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        r#"INSERT INTO "inventory_inbox_messages" ("MessageId", "Consumer", "ProcessedAtUtc")
           VALUES ($1, $2, $3)
           ON CONFLICT ("MessageId", "Consumer") DO NOTHING"#,
    )
    .bind(event.message_id)
    .bind(INVENTORY_WORKER_CONSUMER)
    .bind(OffsetDateTime::now_utc())
    .execute(&mut *tx)
    .await?;

    if inserted.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(None);
    }

    let updated_rows = sqlx::query(
        r#"UPDATE "inventory_stocks"
           SET "AvailableQuantity" = "AvailableQuantity" - $2, "UpdatedAtUtc" = $3
           WHERE "Sku" = $1 AND "AvailableQuantity" >= $2"#,
    )
    .bind(&event.sku)
    .bind(event.quantity)
    .bind(OffsetDateTime::now_utc())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let outcome = determine_inventory_result(updated_rows);
    let now = OffsetDateTime::now_utc();
    let result = InventoryResultEvent {
        message_id: Uuid::new_v4(),
        correlation_id: event.correlation_id,
        order_id: event.order_id,
        sku: event.sku.clone(),
        quantity: event.quantity,
        success: outcome.success,
        reason: outcome.reason,
        occurred_on_utc: now.format(&Rfc3339)?,
    };

    sqlx::query(
        r#"INSERT INTO "inventory_outbox_messages"
            ("MessageId", "CorrelationId", "EventType", "Payload", "OccurredOnUtc", "PublishedOnUtc", "RetryCount", "LastError")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"#,
    )
    .bind(result.message_id)
    .bind(result.correlation_id)
    .bind(INVENTORY_RESULT_EVENT_TYPE)
    .bind(serde_json::to_string(&result)?)
    .bind(now)
    .bind(Option::<OffsetDateTime>::None)
    .bind(0_i32)
    .bind(Option::<String>::None)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Some(event.sku.clone()))
}

pub async fn load_inventory_stock_quantity(
    pool: &PgPool,
    sku: &str,
) -> anyhow::Result<Option<i32>> {
    sqlx::query(
        r#"SELECT "AvailableQuantity" AS available_quantity
           FROM "inventory_stocks" WHERE "Sku" = $1"#,
    )
    .bind(sku)
    .fetch_optional(pool)
    .await?
    .map(|row| row.try_get::<i32, _>("available_quantity"))
    .transpose()
    .context("failed to decode inventory stock quantity")
}

pub async fn list_unpublished_inventory_outbox(
    pool: &PgPool,
    limit: i64,
) -> anyhow::Result<Vec<OutboxMessage>> {
    let rows = sqlx::query(
        r#"WITH picked AS (
               SELECT "Id" FROM "inventory_outbox_messages"
               WHERE "PublishedOnUtc" IS NULL
                 AND ("LockedUntilUtc" IS NULL OR "LockedUntilUtc" <= now())
               ORDER BY "Id" LIMIT $1 FOR UPDATE SKIP LOCKED
           )
           UPDATE "inventory_outbox_messages" AS outbox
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

pub async fn mark_inventory_outbox_published(pool: &PgPool, id: i64) -> anyhow::Result<()> {
    sqlx::query(
        r#"UPDATE "inventory_outbox_messages"
           SET "PublishedOnUtc" = $2, "LockedUntilUtc" = NULL, "LastError" = NULL
           WHERE "Id" = $1"#,
    )
    .bind(id)
    .bind(OffsetDateTime::now_utc())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_inventory_outbox_failed(
    pool: &PgPool,
    id: i64,
    error: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        r#"UPDATE "inventory_outbox_messages"
           SET "RetryCount" = "RetryCount" + 1, "LockedUntilUtc" = NULL, "LastError" = $2
           WHERE "Id" = $1"#,
    )
    .bind(id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}
