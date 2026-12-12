use axes_contracts::{Event, InventoryCommand, InventoryResult};
use axes_service_runtime::messaging::{Outcome, enqueue, first_delivery};
use sqlx::PgPool;
use tracing::info;
use uuid::Uuid;

#[tracing::instrument(name="db.inventory",skip_all,fields(order_id=%event.order_id))]
pub async fn handle_command(
    pool: &PgPool,
    event: &Event<InventoryCommand>,
) -> anyhow::Result<Outcome> {
    if !event.valid() {
        return Ok(Outcome::Invalid("invalid sku or quantity"));
    }
    let mut tx = pool.begin().await?;
    if !first_delivery(&mut tx, event.message_id).await? {
        return Ok(Outcome::Duplicate);
    }
    let release = event.action == InventoryCommand::Release;
    let inserted = sqlx::query(
        "INSERT INTO reservations(order_id,sku,quantity,state)
        VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
    )
    .bind(event.order_id)
    .bind(&event.sku)
    .bind(event.quantity)
    .bind(if release { "Released" } else { "Reserved" })
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        let (sku, quantity, state): (String, i32, String) = sqlx::query_as(
            "SELECT sku,quantity,state FROM reservations WHERE order_id=$1 FOR UPDATE",
        )
        .bind(event.order_id)
        .fetch_one(&mut *tx)
        .await?;
        if sku != event.sku || quantity != event.quantity {
            return Ok(Outcome::Invalid("reservation details mismatch"));
        }
        if !release || state != "Reserved" {
            tx.commit().await?;
            return Ok(Outcome::Duplicate);
        }
        let restored = sqlx::query("UPDATE stocks SET available=available+$2 WHERE sku=$1")
            .bind(sku)
            .bind(quantity)
            .execute(&mut *tx)
            .await?;
        anyhow::ensure!(restored.rows_affected() == 1, "stock missing during release");
        sqlx::query("UPDATE reservations SET state='Released' WHERE order_id=$1")
            .bind(event.order_id)
            .execute(&mut *tx)
            .await?;
    } else if !release {
        let updated =
            sqlx::query("UPDATE stocks SET available=available-$2 WHERE sku=$1 AND available>=$2")
                .bind(&event.sku)
                .bind(event.quantity)
                .execute(&mut *tx)
                .await?;
        let action = if updated.rows_affected() == 1 {
            InventoryResult::Reserved
        } else {
            sqlx::query("UPDATE reservations SET state='Rejected' WHERE order_id=$1")
                .bind(event.order_id)
                .execute(&mut *tx)
                .await?;
            InventoryResult::InsufficientStock
        };
        enqueue(
            &mut tx,
            Event {
                message_id: Uuid::new_v4(),
                order_id: event.order_id,
                sku: event.sku.clone(),
                quantity: event.quantity,
                action,
            },
        )
        .await?;
    }
    tx.commit().await?;
    info!(order_id=%event.order_id,action=?event.action,"db.inventory.committed");
    Ok(Outcome::Applied)
}
