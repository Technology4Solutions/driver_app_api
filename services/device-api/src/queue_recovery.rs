//! Confirmed retries and durable parking without changing existing queue arguments.
use lapin::{message::Delivery, options::*, publisher_confirm::Confirmation, types::AMQPValue, BasicProperties, Channel};
use std::time::Duration;
type Error = Box<dyn std::error::Error + Send + Sync>;
const MAX_RETRIES: u32 = 3;

pub(crate) fn retry_count(properties: &BasicProperties) -> u32 {
    properties.headers().as_ref().and_then(|h| h.inner().get("x-retry-count")).and_then(|v| match v {
        AMQPValue::LongInt(n) if *n >= 0 => Some(*n as u32),
        AMQPValue::LongLongInt(n) if *n >= 0 => Some((*n).min(u32::MAX as i64) as u32),
        _ => None,
    }).unwrap_or(0)
}

pub(crate) async fn declare(channel: &Channel, queue: &str) -> Result<(), Error> {
    channel.queue_declare(&format!("{queue}.failed"), QueueDeclareOptions {durable: true, ..Default::default()}, Default::default()).await?;
    Ok(())
}

pub(crate) async fn recover(channel: &Channel, queue: &str, delivery: &Delivery, error: &str, permanent: bool) {
    let retry = retry_count(&delivery.properties);
    let parking = permanent || retry >= MAX_RETRIES;
    let destination = if parking {format!("{queue}.failed")} else {queue.to_owned()};
    let mut headers = delivery.properties.headers().clone().unwrap_or_default();
    if !parking {
        headers.insert("x-retry-count".into(), AMQPValue::LongInt((retry + 1) as i32));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let properties = delivery.properties.clone().with_headers(headers).with_delivery_mode(2);
    let result: Result<(), Error> = async {
        tokio::time::timeout(Duration::from_secs(5), async {
            match channel.basic_publish("", &destination, BasicPublishOptions {mandatory: true, ..Default::default()}, &delivery.data, properties).await?.await? {
                Confirmation::Ack(None) => Ok(()),
                _ => Err("recovery message was not confirmed and routed".into()),
            }
        }).await?
    }.await;
    match result {
        Ok(()) => {
            tracing::error!(queue, %destination, retry, parking, error, "failed event retained");
            if let Err(ack_error) = delivery.ack(BasicAckOptions::default()).await {
                tracing::error!(%ack_error, "recovery confirmed but original acknowledgement failed; redelivery possible");
            }
        }
        Err(publish_error) => {
            tracing::error!(%publish_error, queue, "recovery publish failed; requeueing original");
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Err(nack_error) = delivery.nack(BasicNackOptions {multiple: false, requeue: true}).await {
                tracing::error!(%nack_error, "requeue failed; original remains unacknowledged");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_headers_handle_missing_invalid_and_large_counts() {
        assert_eq!(retry_count(&BasicProperties::default()), 0);
        for (value, expected) in [(AMQPValue::LongInt(2), 2), (AMQPValue::LongInt(-1), 0), (AMQPValue::LongLongInt(i64::MAX), u32::MAX), (AMQPValue::Boolean(true), 0)] {
            let mut headers = lapin::types::FieldTable::default();
            headers.insert("x-retry-count".into(), value);
            assert_eq!(retry_count(&BasicProperties::default().with_headers(headers)), expected);
        }
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use lapin::{Connection, ConnectionProperties};

    #[tokio::test]
    #[ignore = "requires disposable TEST_RABBITMQ_URL"]
    async fn retries_park_original_payload_and_preserve_it_when_publication_fails() {
        let connection = Connection::connect(&std::env::var("TEST_RABBITMQ_URL").unwrap(), ConnectionProperties::default()).await.unwrap();
        let channel = connection.create_channel().await.unwrap();
        channel.confirm_select(ConfirmSelectOptions::default()).await.unwrap();
        let queue = format!("recovery-test-{}-{}", std::process::id(), chrono::Utc::now().timestamp_nanos_opt().unwrap());
        channel.queue_declare(&queue, QueueDeclareOptions {durable: true, ..Default::default()}, Default::default()).await.unwrap();
        declare(&channel, &queue).await.unwrap();
        channel.basic_publish("", &queue, BasicPublishOptions::default(), b"original event", BasicProperties::default().with_delivery_mode(2)).await.unwrap().await.unwrap();
        for expected in 0..=MAX_RETRIES {
            let message = channel.basic_get(&queue, BasicGetOptions::default()).await.unwrap().unwrap();
            assert_eq!(retry_count(&message.delivery.properties), expected);
            recover(&channel, &queue, &message.delivery, "database unavailable", false).await;
        }
        assert!(channel.basic_get(&queue, BasicGetOptions::default()).await.unwrap().is_none());
        let failed_queue = format!("{queue}.failed");
        let failed = channel.basic_get(&failed_queue, BasicGetOptions::default()).await.unwrap().unwrap();
        assert_eq!(failed.delivery.data, b"original event");
        assert_eq!(failed.delivery.properties.delivery_mode(), &Some(2));
        assert_eq!(retry_count(&failed.delivery.properties), MAX_RETRIES);

        // A failed recovery publication must requeue, never acknowledge/drop the source.
        let closed = connection.create_channel().await.unwrap();
        closed.close(200, "test failure").await.unwrap();
        recover(&closed, &failed_queue, &failed.delivery, "publication unavailable", true).await;
        let preserved = channel.basic_get(&failed_queue, BasicGetOptions::default()).await.unwrap().unwrap();
        assert_eq!(preserved.delivery.data, b"original event");
        assert!(preserved.delivery.redelivered);
        preserved.delivery.ack(BasicAckOptions::default()).await.unwrap();
        channel.queue_delete(&queue, QueueDeleteOptions::default()).await.unwrap();
        channel.queue_delete(&failed_queue, QueueDeleteOptions::default()).await.unwrap();
        connection.close(200, "done").await.unwrap();
    }
}
