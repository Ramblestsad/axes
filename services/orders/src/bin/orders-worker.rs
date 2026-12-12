use axes_orders::store::{apply_inventory_result_message, cancel_expired};
use axes_service_runtime::{
    messaging::{Domain, KafkaSettings, connect, run_worker},
    observability::init_observability,
    shutdown_token,
};
use std::time::Duration;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let guard = init_observability("orders-worker");
    let pool = connect(&std::env::var("DATABASE_WRITE_URL")?, Domain::Orders).await?;
    let token = shutdown_token();
    let kafka = KafkaSettings::from_env();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let expiry = async {
        loop {
            tick.tick().await;
            if let Err(error) = cancel_expired(&pool).await {
                tracing::warn!(%error, "expiry scan failed");
            }
        }
    };
    tokio::select! {
        result = run_worker(&pool, Domain::Orders, &kafka, &token, apply_inventory_result_message) => result?,
        _ = expiry => {}
    }
    guard.shutdown()
}
