use std::{future::Future, time::Duration};

use anyhow::Context;
use rdkafka::{
    ClientConfig, Message,
    consumer::{Consumer, StreamConsumer},
    producer::{FutureProducer, FutureRecord},
};
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;
use tracing::{error, warn};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaSettings {
    pub brokers: String,
    pub order_created_topic: String,
    pub inventory_result_topic: String,
}

impl KafkaSettings {
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        Self {
            brokers: lookup("AXES_KAFKA_BROKERS").unwrap_or_else(|| "localhost:9092".to_string()),
            order_created_topic: lookup("AXES_KAFKA_ORDER_CREATED_TOPIC")
                .unwrap_or_else(|| "orders.created.v1".to_string()),
            inventory_result_topic: lookup("AXES_KAFKA_INVENTORY_RESULT_TOPIC")
                .unwrap_or_else(|| "inventory.result.v1".to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OutboxMessage {
    pub id: i64,
    pub message_id: Uuid,
    pub payload: String,
}

pub fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

pub fn shutdown_token() -> CancellationToken {
    let token = CancellationToken::new();
    let signal_token = token.clone();
    tokio::spawn(async move {
        let ctrl_c = tokio::signal::ctrl_c();

        #[cfg(unix)]
        let terminate = async {
            if let Ok(mut signal) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                signal.recv().await;
            }
        };

        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
        signal_token.cancel();
    });
    token
}

pub fn build_producer(kafka: &KafkaSettings) -> anyhow::Result<FutureProducer> {
    ClientConfig::new()
        .set("bootstrap.servers", &kafka.brokers)
        .set("message.timeout.ms", "5000")
        .create()
        .context("failed to build kafka producer")
}

pub fn build_consumer(
    kafka: &KafkaSettings,
    group_id: &str,
    topic: &str,
) -> anyhow::Result<StreamConsumer> {
    let consumer: StreamConsumer = ClientConfig::new()
        .set("group.id", group_id)
        .set("bootstrap.servers", &kafka.brokers)
        .set("enable.auto.commit", "false")
        .set("auto.offset.reset", "earliest")
        .create()
        .context("failed to build kafka consumer")?;
    consumer
        .subscribe(&[topic])
        .context("failed to subscribe kafka topic")?;
    Ok(consumer)
}

pub async fn publish_outbox_loop<ListFuture, ListFn, OkFuture, OkFn, ErrFuture, ErrFn>(
    producer: FutureProducer,
    topic: String,
    token: CancellationToken,
    list_messages: ListFn,
    mark_published: OkFn,
    mark_failed: ErrFn,
) -> anyhow::Result<()>
where
    ListFn: Fn() -> ListFuture,
    ListFuture: Future<Output = anyhow::Result<Vec<OutboxMessage>>>,
    OkFn: Fn(i64) -> OkFuture,
    OkFuture: Future<Output = anyhow::Result<()>>,
    ErrFn: Fn(i64, String) -> ErrFuture,
    ErrFuture: Future<Output = anyhow::Result<()>>,
{
    let mut ticker = interval(Duration::from_millis(500));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = token.cancelled() => return Ok(()),
            _ = ticker.tick() => {
                for message in list_messages().await? {
                    let key = message.message_id.to_string();
                    match producer.send(
                        FutureRecord::to(&topic).payload(&message.payload).key(&key),
                        Duration::from_secs(5),
                    ).await {
                        Ok(_) => mark_published(message.id).await?,
                        Err((error, _)) => {
                            warn!(error = %error, outbox_id = message.id, "failed to publish outbox message");
                            mark_failed(message.id, error.to_string()).await?;
                        }
                    }
                }
            }
        }
    }
}

pub fn decode_event<T>(message: &rdkafka::message::BorrowedMessage<'_>, label: &str) -> Option<T>
where
    T: serde::de::DeserializeOwned,
{
    let payload = match message.payload_view::<str>() {
        Some(Ok(payload)) => payload,
        Some(Err(error)) => {
            error!(error = %error, %label, "kafka payload is not valid utf8");
            return None;
        }
        None => {
            warn!(%label, "kafka payload missing");
            return None;
        }
    };

    match serde_json::from_str(payload) {
        Ok(event) => Some(event),
        Err(error) => {
            error!(error = %error, %label, "failed to deserialize kafka event");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kafka_settings_have_local_defaults() {
        let settings = KafkaSettings::from_lookup(|_| None);
        assert_eq!(settings.brokers, "localhost:9092");
        assert_eq!(settings.order_created_topic, "orders.created.v1");
        assert_eq!(settings.inventory_result_topic, "inventory.result.v1");
    }
}
