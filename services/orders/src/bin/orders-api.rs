use axes_service_runtime::{observability::init_observability, shutdown_token};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let guard = init_observability("orders-api");
    let address: std::net::SocketAddr = std::env::var("ORDERS_HTTP_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8080".to_string())
        .parse()?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    let token = shutdown_token();

    tracing::info!(%address, "orders API started");
    axum::serve(listener, axes_orders::api::router().await?)
        .with_graceful_shutdown(async move { token.cancelled().await })
        .await?;
    guard.shutdown()
}
