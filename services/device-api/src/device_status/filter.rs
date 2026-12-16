use super::Update;
use chrono::{Duration, NaiveDateTime};

pub(super) struct Filter {
    client: redis::Client,
    connection: Option<redis::aio::MultiplexedConnection>,
    interval: i64,
}

impl Filter {
    pub fn new(url: &str, interval: i64) -> Result<Self, redis::RedisError> {
        Ok(Self {
            client: redis::Client::open(url)?,
            connection: None,
            interval,
        })
    }

    pub async fn allows(&mut self, request: &Update) -> bool {
        match tokio::time::timeout(std::time::Duration::from_secs(2), self.check(request)).await {
            Ok(Ok(allowed)) => allowed,
            error => {
                // Java also fails open when Redis is unavailable.
                tracing::warn!(?error, "device status filter unavailable; allowing update");
                self.connection = None;
                true
            }
        }
    }

    async fn check(&mut self, request: &Update) -> Result<bool, redis::RedisError> {
        if self.connection.is_none() {
            self.connection = Some(self.client.get_multiplexed_async_connection().await?);
        }
        let date = NaiveDateTime::parse_from_str(&request.status_date, "%Y-%m-%d %H:%M:%S")
            .expect("validated request date");
        let cutoff = (date - Duration::seconds(self.interval))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        // Same key/value and 24-hour TTL as Java. Atomic across Rust replicas.
        // Read only: failed writes must remain eligible for retry.
        redis::Script::new(
            r#"
            local previous = redis.call('GET', KEYS[1])
            if previous and (previous >= ARGV[1] or previous > ARGV[2]) then return 0 end
            return 1
        "#,
        )
        .key(format!("device:last_status_date:{}", request.device_imei))
        .arg(&request.status_date)
        .arg(cutoff)
        .invoke_async(self.connection.as_mut().unwrap())
        .await
    }
    pub async fn committed(&mut self, request: &Update) {
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            if self.connection.is_none() {
                self.connection = Some(self.client.get_multiplexed_async_connection().await?);
            }
            // Never move the watermark backwards when replicas commit out of order.
            redis::Script::new(r#"
                local previous = redis.call('GET', KEYS[1])
                if not previous or previous < ARGV[1] then
                    redis.call('SET', KEYS[1], ARGV[1], 'EX', 86400)
                end
                return 1
            "#)
            .key(format!("device:last_status_date:{}", request.device_imei))
            .arg(&request.status_date)
            .invoke_async::<i32>(self.connection.as_mut().unwrap()).await
        }).await;
        if !matches!(result, Ok(Ok(_))) {
            tracing::warn!("status saved but filter watermark unavailable");
            self.connection = None;
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable TEST_REDIS_URL"]
    async fn watermark_advances_only_after_commit() {
        let url = std::env::var("TEST_REDIS_URL").unwrap();
        let mut filter = Filter::new(&url, 15).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(include_str!("../../tests/fixtures/device_status.json")).unwrap();
        let imei = format!("filter-test-{}-{}", std::process::id(), chrono::Utc::now().timestamp_nanos_opt().unwrap());
        value["ReaxiumParameters"]["DeviceStatus"]["device_imei"] = serde_json::json!(imei);
        let request: Update = serde_json::from_value(value["ReaxiumParameters"]["DeviceStatus"].clone()).unwrap();
        assert!(filter.allows(&request).await);
        assert!(filter.allows(&request).await, "failed write must remain retryable");
        filter.committed(&request).await;
        assert!(!filter.allows(&request).await, "committed update must be filtered");
        let mut connection = redis::Client::open(url).unwrap().get_multiplexed_async_connection().await.unwrap();
        redis::cmd("DEL").arg(format!("device:last_status_date:{imei}")).query_async::<i32>(&mut connection).await.unwrap();
    }
}
