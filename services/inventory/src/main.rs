use axes_inventory::store::handle_command;
use axes_service_runtime::{
    messaging::{Domain, KafkaSettings, connect, run_worker},
    observability::init_observability,
    shutdown_token,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let guard = init_observability("inventory-worker");
    let pool = connect(&std::env::var("DATABASE_WRITE_URL")?, Domain::Inventory).await?;
    run_worker(
        &pool,
        Domain::Inventory,
        &KafkaSettings::from_env(),
        &shutdown_token(),
        handle_command,
    )
    .await?;
    guard.shutdown()
}
