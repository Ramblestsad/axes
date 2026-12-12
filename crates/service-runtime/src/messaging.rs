use std::{env, time::Duration};

use crate::observability::{attach_traceparent, traceparent};
use anyhow::Context;
use axes_contracts::Event;
use rdkafka::{
    ClientConfig, Message,
    consumer::{CommitMode, Consumer, StreamConsumer},
    message::{BorrowedMessage, Header, Headers, OwnedHeaders},
    producer::{FutureProducer, FutureRecord},
};
use serde::{Serialize, de::DeserializeOwned};
use sqlx::{
    PgPool, Postgres, Transaction,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::time::{MissedTickBehavior, interval, sleep};
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, info, warn};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub enum Domain {
    Orders,
    Inventory,
}

pub async fn connect(url: &str, domain: Domain) -> anyhow::Result<PgPool> {
    let schema = match domain {
        Domain::Orders => "ordering",
        Domain::Inventory => "inventory",
    };
    let options = url
        .parse::<PgConnectOptions>()?
        .options([("search_path", schema), ("statement_timeout", "10000")]);
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(3))
        .connect_with(options)
        .await?;
    sqlx::query("SELECT 1 FROM outbox LIMIT 0")
        .execute(&pool)
        .await
        .context("initialize sql/schema.sql first")?;
    Ok(pool)
}

pub struct KafkaSettings {
    pub brokers: String,
    pub commands: String,
    pub results: String,
}
impl KafkaSettings {
    pub fn from_env() -> Self {
        Self {
            brokers: env::var("AXES_KAFKA_BROKERS").unwrap_or_else(|_| "localhost:9092".into()),
            commands: env::var("AXES_KAFKA_COMMAND_TOPIC")
                .unwrap_or_else(|_| "inventory.commands.v2".into()),
            results: env::var("AXES_KAFKA_RESULT_TOPIC")
                .unwrap_or_else(|_| "inventory.results.v2".into()),
        }
    }
}

pub async fn enqueue<T: Serialize>(
    tx: &mut Transaction<'_, Postgres>,
    event: Event<T>,
) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO outbox(message_id,order_id,payload,traceparent) VALUES ($1,$2,$3,$4)")
        .bind(event.message_id)
        .bind(event.order_id)
        .bind(serde_json::to_string(&event)?)
        .bind(traceparent())
        .execute(&mut **tx)
        .await?;
    info!(order_id=%event.order_id,message_id=%event.message_id,"db.outbox.enqueue");
    Ok(())
}

pub async fn first_delivery(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> sqlx::Result<bool> {
    let inserted = sqlx::query("INSERT INTO inbox(message_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    Ok(inserted.rows_affected() == 1)
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Applied,
    Duplicate,
    Invalid(&'static str),
}

pub async fn run_worker<T: DeserializeOwned>(
    pool: &PgPool,
    domain: Domain,
    kafka: &KafkaSettings,
    token: &CancellationToken,
    handle: impl AsyncFn(&PgPool, &Event<T>) -> anyhow::Result<Outcome>,
) -> anyhow::Result<()> {
    let (group, input, output) = match domain {
        Domain::Orders => ("axes-orders-v2", &kafka.results, &kafka.commands),
        Domain::Inventory => ("axes-inventory-v2", &kafka.commands, &kafka.results),
    };
    let mut config = ClientConfig::new();
    config.set("bootstrap.servers", &kafka.brokers);
    let producer: FutureProducer = config.clone().set("message.timeout.ms", "5000").create()?;
    let consumer: StreamConsumer = config
        .set("group.id", group)
        .set("enable.auto.commit", "false")
        .set("auto.offset.reset", "earliest")
        .create()?;
    consumer.subscribe(&[input])?;
    info!(group, input, output, "worker.started");
    tokio::select! {
        _ = token.cancelled() => Ok(()),
        result = publish_loop(pool, &producer, output) => result,
        result = consume_loop(pool, &consumer, handle) => result,
    }
}

async fn publish_loop(pool: &PgPool, producer: &FutureProducer, topic: &str) -> anyhow::Result<()> {
    let mut ticker = interval(Duration::from_millis(500));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if let Err(error) = publish_batch(pool, producer, topic).await {
            warn!(%error,"outbox database unavailable");
            sleep(Duration::from_secs(2)).await;
        }
    }
}

#[derive(sqlx::FromRow)]
pub struct OutboxMessage {
    pub id: i64,
    pub order_id: Uuid,
    pub message_id: Uuid,
    pub payload: String,
    pub traceparent: Option<String>,
}

pub async fn claim_batch(pool: &PgPool) -> sqlx::Result<Vec<OutboxMessage>> {
    sqlx::query_as("WITH picked AS (
        SELECT id FROM outbox WHERE published_at IS NULL AND available_at<=now()
        ORDER BY available_at,id LIMIT 50 FOR UPDATE SKIP LOCKED
    ) UPDATE outbox o SET available_at=now()+interval '5 minutes'
        FROM picked WHERE o.id=picked.id RETURNING o.id,o.order_id,o.message_id,o.payload,o.traceparent")
        .fetch_all(pool).await
}

pub async fn defer(pool: &PgPool, id: i64, error: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE outbox SET attempts=attempts+1,last_error=$2,
        available_at=now()+power(2,least(attempts,8))*interval '1 second'
        WHERE id=$1 AND published_at IS NULL",
    )
    .bind(id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

async fn publish_batch(
    pool: &PgPool,
    producer: &FutureProducer,
    topic: &str,
) -> anyhow::Result<()> {
    for msg in claim_batch(pool).await? {
        let span =
            tracing::info_span!("kafka.publish",otel.kind="producer",%topic,order_id=%msg.order_id);
        if let Some(parent) = &msg.traceparent {
            attach_traceparent(&span, parent);
        }
        publish(pool, producer, topic, &msg)
            .instrument(span)
            .await?;
    }
    Ok(())
}

async fn publish(
    pool: &PgPool,
    producer: &FutureProducer,
    topic: &str,
    msg: &OutboxMessage,
) -> sqlx::Result<()> {
    let key = msg.order_id.to_string();
    let mut headers = OwnedHeaders::new();
    if let Some(parent) = traceparent() {
        headers = headers.insert(Header { key: "traceparent", value: Some(parent.as_str()) });
    }
    let record = FutureRecord::to(topic)
        .key(&key)
        .payload(&msg.payload)
        .headers(headers);
    match producer.send(record, Duration::ZERO).await {
        Ok(_) => {
            sqlx::query("UPDATE outbox SET published_at=now(),last_error=NULL WHERE id=$1")
                .bind(msg.id)
                .execute(pool)
                .await?;
            info!(%topic, order_id = %msg.order_id, message_id = %msg.message_id, "kafka.published");
        }
        Err((err, _)) => {
            warn!(%err,%topic, order_id = %msg.order_id, "kafka.publish.failed");
            defer(pool, msg.id, &err.to_string()).await?;
        }
    }
    Ok(())
}

async fn consume_loop<T: DeserializeOwned>(
    pool: &PgPool,
    consumer: &StreamConsumer,
    handle: impl AsyncFn(&PgPool, &Event<T>) -> anyhow::Result<Outcome>,
) -> anyhow::Result<()> {
    loop {
        let msg = match consumer.recv().await {
            Ok(m) => m,
            Err(error) => {
                warn!(%error,"kafka.receive.failed");
                sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let span =
            tracing::info_span!("kafka.consume", otel.kind = "consumer", topic = msg.topic());
        if let Some(parent) = msg
            .headers()
            .and_then(|h| h.iter().find(|h| h.key == "traceparent"))
            .and_then(|h| h.value)
            .and_then(|v| std::str::from_utf8(v).ok())
        {
            attach_traceparent(&span, parent);
        }
        process(pool, &msg, &handle).instrument(span).await;
        if let Err(error) = consumer.commit_message(&msg, CommitMode::Async) {
            warn!(%error, "offset commit failed, inbox will suppress replay");
        }
    }
}

async fn process<T: DeserializeOwned>(
    pool: &PgPool,
    msg: &BorrowedMessage<'_>,
    handle: &impl AsyncFn(&PgPool, &Event<T>) -> anyhow::Result<Outcome>,
) {
    let event = serde_json::from_slice::<Event<T>>(msg.payload().unwrap_or_default());
    let mut attempt = 0;
    loop {
        let result = match &event {
            Ok(e) if e.valid() => {
                info!(order_id = %e.order_id, message_id = %e.message_id, topic = msg.topic(), attempt, "kafka.received");
                handle(pool, e).await
            }
            Ok(_) => Ok(Outcome::Invalid("invalid sku or quantity")),
            Err(_) => Ok(Outcome::Invalid("missing or malformed event")),
        };
        let reason = match result {
            Ok(Outcome::Invalid(reason)) => reason.to_owned(),
            Ok(_) => return,
            Err(error) if attempt < 3 => {
                warn!(%error, attempt, "retrying transaction");
                sleep(Duration::from_millis(250 << attempt)).await;
                attempt += 1;
                continue;
            }
            Err(error) => format!("transaction failed after retries: {error}"),
        };
        match quarantine(pool, msg, &reason).await {
            Ok(()) => return,
            Err(error) => {
                warn!(%error,"cannot persist failed record, retaining offset");
                sleep(Duration::from_secs(3)).await;
                attempt = 0;
            }
        }
    }
}

async fn quarantine(pool: &PgPool, msg: &BorrowedMessage<'_>, reason: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO dead_letters(topic,partition_id,message_offset,payload,reason)
        VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
    )
    .bind(msg.topic())
    .bind(msg.partition())
    .bind(msg.offset())
    .bind(msg.payload())
    .bind(reason)
    .execute(pool)
    .await?;
    warn!(
        topic = msg.topic(),
        partition = msg.partition(),
        offset = msg.offset(),
        reason,
        "kafka.quarantined"
    );
    Ok(())
}
