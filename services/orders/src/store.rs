use axes_contracts::{Event, InventoryCommand, InventoryResult};
use axes_service_runtime::{
    messaging::{Outcome, enqueue, first_delivery},
    observability::{attach_traceparent, traceparent},
};
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use tracing::{Instrument, info};
use uuid::Uuid;

use crate::{CreateOrderRequest, OrderStatus};

#[derive(Debug, sqlx::FromRow)]
pub struct OrderRecord {
    pub id: Uuid,
    pub sku: String,
    pub quantity: i32,
    pub status: OrderStatus,
    pub failure_reason: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub traceparent: Option<String>,
}

impl OrderRecord {
    fn command(&self, action: InventoryCommand) -> Event<InventoryCommand> {
        Event {
            message_id: Uuid::new_v4(),
            order_id: self.id,
            sku: self.sku.clone(),
            quantity: self.quantity,
            action,
        }
    }
}

pub enum Creation {
    Created(OrderRecord),
    Existing(OrderRecord),
    Conflict,
}

#[tracing::instrument(name="db.create_order",skip_all,fields(%request_id))]
pub async fn insert_order_with_outbox(
    pool: &PgPool,
    owner: &str,
    request_id: Uuid,
    payload: &CreateOrderRequest,
    ttl_seconds: i32,
) -> anyhow::Result<Creation> {
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query_as::<_, OrderRecord>(
        "INSERT INTO orders(id,owner_id,request_id,sku,quantity,status,traceparent,expires_at)
         VALUES ($1,$2,$3,$4,$5,'Pending',$6,now()+make_interval(secs=>$7::integer))
         ON CONFLICT(owner_id,request_id) DO NOTHING RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(owner)
    .bind(request_id)
    .bind(&payload.sku)
    .bind(payload.quantity)
    .bind(traceparent())
    .bind(ttl_seconds)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(order) = inserted {
        enqueue(&mut tx, order.command(InventoryCommand::Reserve)).await?;
        tx.commit().await?;
        info!(order_id=%order.id,"db.order.created");
        return Ok(Creation::Created(order));
    }
    let order = sqlx::query_as::<_, OrderRecord>(
        "SELECT * FROM orders WHERE owner_id=$1 AND request_id=$2",
    )
    .bind(owner)
    .bind(request_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    if order.sku != payload.sku || order.quantity != payload.quantity {
        return Ok(Creation::Conflict);
    }
    Ok(Creation::Existing(order))
}

pub async fn get_order_by_id(
    pool: &PgPool,
    owner: &str,
    id: Uuid,
) -> sqlx::Result<Option<OrderRecord>> {
    sqlx::query_as("SELECT * FROM orders WHERE id=$1 AND owner_id=$2")
        .bind(id)
        .bind(owner)
        .fetch_optional(pool)
        .await
}

async fn cancel(tx: &mut Transaction<'_, Postgres>, order: &OrderRecord) -> anyhow::Result<()> {
    sqlx::query("UPDATE orders SET status='Cancelled',failure_reason='timeout',updated_at=now() WHERE id=$1")
        .bind(order.id).execute(&mut **tx).await?;
    enqueue(tx, order.command(InventoryCommand::Release)).await?;
    info!(order_id=%order.id,"db.order.timeout");
    Ok(())
}

pub async fn cancel_expired(pool: &PgPool) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let expired = sqlx::query_as::<_, OrderRecord>(
        "SELECT * FROM orders WHERE status='Pending' AND expires_at<=now()
         ORDER BY expires_at LIMIT 50 FOR UPDATE SKIP LOCKED",
    )
    .fetch_all(&mut *tx)
    .await?;
    for order in expired {
        let span = tracing::info_span!("db.cancel_order",order_id=%order.id);
        if let Some(parent) = &order.traceparent {
            attach_traceparent(&span, parent);
        }
        cancel(&mut tx, &order).instrument(span).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[tracing::instrument(name="db.apply_result",skip_all,fields(order_id=%event.order_id))]
pub async fn apply_inventory_result_message(
    pool: &PgPool,
    event: &Event<InventoryResult>,
) -> anyhow::Result<Outcome> {
    let mut tx = pool.begin().await?;
    if !first_delivery(&mut tx, event.message_id).await? {
        return Ok(Outcome::Duplicate);
    }
    let Some(order) =
        sqlx::query_as::<_, OrderRecord>("SELECT * FROM orders WHERE id=$1 FOR UPDATE")
            .bind(event.order_id)
            .fetch_optional(&mut *tx)
            .await?
    else {
        return Ok(Outcome::Invalid("order missing"));
    };
    if order.sku != event.sku || order.quantity != event.quantity {
        return Ok(Outcome::Invalid("order details mismatch"));
    }
    let (status, reason) = match event.action {
        InventoryResult::Reserved => (OrderStatus::Confirmed, None),
        InventoryResult::InsufficientStock => (OrderStatus::Rejected, Some("insufficient_stock")),
    };
    if order.status != OrderStatus::Pending {
        if order.status != OrderStatus::Cancelled && order.status != status {
            return Ok(Outcome::Invalid("conflicting final result"));
        }
        tx.commit().await?;
        return Ok(Outcome::Duplicate);
    }
    let applied = sqlx::query(
        "UPDATE orders SET status=$2,failure_reason=$3,updated_at=now()
        WHERE id=$1 AND expires_at>clock_timestamp()",
    )
    .bind(order.id)
    .bind(status)
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    let final_status = if applied.rows_affected() == 0 {
        cancel(&mut tx, &order).await?;
        OrderStatus::Cancelled
    } else {
        status
    };
    tx.commit().await?;
    info!(order_id = %order.id, status = ?final_status, "db.order.finalized");
    Ok(Outcome::Applied)
}
