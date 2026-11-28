use super::broadcast::row_json;
use serde_json::{json, Value};
use sqlx::MySqlPool;
use std::{env, time::Duration};
type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Broadcaster {
    pub enabled: bool,
    client: reqwest::Client,
    url: String,
    username: String,
    password: String,
}
impl Broadcaster {
    pub fn from_env() -> Result<Self, Error> {
        let enabled = super::broadcast_enabled_from_env()?;
        let url = env::var("DEVICES_API_EXPORT_DEVICE_STATUS_URL").unwrap_or_default();
        let username = env::var("DISPATCHER_USERNAME").unwrap_or_default();
        let password = env::var("DISPATCHER_PASSWORD").unwrap_or_default();
        if enabled && (url.is_empty() || username.is_empty() || password.is_empty()) {
            return Err("enabled status broadcasts require URL and DISPATCHER_USERNAME and DISPATCHER_PASSWORD".into());
        }
        if enabled {
            reqwest::Url::parse(&url)?;
        }
        Ok(Self {
            enabled,
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(3))
                .user_agent("DeviceApiWebSocketClient/1.0")
                .build()?,
            url,
            username,
            password,
        })
    }
    pub async fn send(&self, content: Value) {
        if let Err(error) = self.dispatch(content).await {
            tracing::error!(%error, "Error dispatching WebSocket message asynchronously");
        }
    }

    async fn dispatch(&self, content: Value) -> Result<(), Error> {
        let response = self
            .client
            .post(&self.url)
            .basic_auth(&self.username, Some(&self.password))
            .json(&json!({"ReaxiumParameters":{"WebSocketPusher":{"content":content}}}))
            .send()
            .await?
            .error_for_status()?;
        let body: Value = response.json().await?;
        if body["ReaxiumResponse"]["code"].as_i64() != Some(0) {
            return Err("HTTP dashboard dispatcher did not report success".into());
        }
        tracing::info!(dispatcher_code = 0, "WebSocket dispatcher accepted message");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::post,
        Json, Router,
    };

    fn broadcaster(url: String, timeout: Duration) -> Broadcaster {
        Broadcaster {
            enabled: true,
            client: reqwest::Client::builder().timeout(timeout).build().unwrap(),
            url,
            username: "dispatcher".into(),
            password: "password".into(),
        }
    }

    #[tokio::test]
    async fn dispatch_requires_http_success_and_application_code_zero() {
        for (status, response, succeeds) in [
            (StatusCode::OK, r#"{"ReaxiumResponse":{"code":0}}"#, true),
            (StatusCode::OK, r#"{"ReaxiumResponse":{"code":3}}"#, false),
            (StatusCode::OK, r#"{"ReaxiumResponse":{"code":500}}"#, false),
            (StatusCode::OK, r#"{"ReaxiumResponse":{}}"#, false),
            (
                StatusCode::OK,
                r#"{"ReaxiumResponse":{"code":null}}"#,
                false,
            ),
            (StatusCode::OK, r#"{"ReaxiumResponse":{"code":"0"}}"#, false),
            (StatusCode::OK, "{}", false),
            (StatusCode::OK, "not JSON", false),
            (StatusCode::NO_CONTENT, "", false),
            (
                StatusCode::UNAUTHORIZED,
                r#"{"ReaxiumResponse":{"code":0}}"#,
                false,
            ),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                r#"{"ReaxiumResponse":{"code":0}}"#,
                false,
            ),
        ] {
            let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
            let app = Router::new().route(
                "/dispatch",
                post(move |headers: HeaderMap, Json(request): Json<Value>| {
                    let sender = sender.clone();
                    async move {
                        sender.send((headers, request)).unwrap();
                        (status, response)
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let broadcaster = broadcaster(
                format!("http://{}/dispatch", listener.local_addr().unwrap()),
                Duration::from_secs(2),
            );
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let content = json!({"device_id":935,"traffic_label":"ACCESS_TRAFFIC"});
            assert_eq!(
                broadcaster.dispatch(content.clone()).await.is_ok(),
                succeeds,
                "HTTP {status}, body {response}"
            );
            let (headers, request) = receiver.try_recv().unwrap();
            assert_eq!(
                headers["authorization"],
                "Basic ZGlzcGF0Y2hlcjpwYXNzd29yZA=="
            );
            assert_eq!(
                request,
                json!({"ReaxiumParameters":{"WebSocketPusher":{"content":content}}})
            );
            assert!(receiver.try_recv().is_err(), "dispatch must not retry");
            server.abort();
            let _ = server.await;
        }
    }

    #[tokio::test]
    async fn dispatch_returns_connection_errors() {
        let broadcaster = broadcaster("http://127.0.0.1:0/dispatch".into(), Duration::from_secs(1));
        assert!(broadcaster.dispatch(json!({})).await.is_err());
    }

    #[tokio::test]
    async fn dispatch_returns_timeout_errors_without_retrying() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().route(
            "/dispatch",
            post(move || {
                let sender = sender.clone();
                async move {
                    sender.send(()).unwrap();
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Json(json!({"ReaxiumResponse":{"code":0}}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let broadcaster = broadcaster(
            format!("http://{}/dispatch", listener.local_addr().unwrap()),
            Duration::from_millis(100),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let error = broadcaster.dispatch(json!({})).await.unwrap_err();
        assert!(error.downcast_ref::<reqwest::Error>().unwrap().is_timeout());
        assert!(receiver.try_recv().is_ok());
        assert!(receiver.try_recv().is_err(), "dispatch must not retry");
        server.abort();
        let _ = server.await;
    }
}

async fn one(pool: &MySqlPool, query: &str, id: i64) -> Result<Value, sqlx::Error> {
    sqlx::query(query)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .map(row_json)
        .transpose()
        .map(|value| value.unwrap_or(Value::Null))
}
fn as_id(value: &Value) -> i64 {
    value.as_i64().unwrap_or(0)
}
fn text(value: &Value) -> Value {
    if value.is_null() || value.is_string() {
        value.clone()
    } else {
        json!(value.to_string())
    }
}

// Build the Java DeviceLocationDTO shape, rather than the legacy ZeroMQ payload.
pub(super) async fn payload(pool: &MySqlPool, device_id: i64) -> Result<Value, sqlx::Error> {
    let serial: String =
        sqlx::query_scalar("SELECT device_serial FROM reaxium_device WHERE device_id=?")
            .bind(device_id)
            .fetch_one(pool)
            .await?;
    let stored = one(pool, "SELECT s.temperature, s.battery_power_level, s.is_charging, s.bus_info, s.installed_app_version, DATE_FORMAT(s.last_status_update, '%Y-%m-%d %H:%i:%s') AS last_status_update, DATE_FORMAT(s.last_sync, '%Y-%m-%d %H:%i:%s') AS last_sync, l.user_id, l.latitude, l.longitude, l.speed, l.accuracy, l.bearing, l.lag_time FROM device_status s JOIN device_location l ON l.device_location_id=s.device_location_id WHERE s.device_id=? LIMIT 1", device_id).await?;
    let user = one(
        pool,
        "SELECT * FROM users WHERE user_id=? LIMIT 1",
        as_id(&stored["user_id"]),
    )
    .await?;
    let driver = if user.is_null() {
        Value::Null
    } else {
        let mut fields = serde_json::Map::new();
        for name in [
            "user_id",
            "document_id",
            "first_name",
            "second_name",
            "first_last_name",
            "status_id",
            "user_type_id",
            "user_photo",
            "business_id",
            "email",
            "birthdate",
            "fingerprint",
            "rfid",
            "business_master_id",
            "gender",
        ] {
            fields.insert(name.into(), user[name].clone());
        }
        fields.insert("second_last_name".into(), Value::Null);
        for name in [
            "user_id",
            "status_id",
            "user_type_id",
            "business_id",
            "business_master_id",
        ] {
            fields.insert(name.into(), json!(as_id(&user[name])));
        }
        Value::Object(fields)
    };
    let mut activity = one(
        pool,
        "SELECT *, CAST(UNIX_TIMESTAMP(activity_date)*1000 AS SIGNED) AS activity_date_millis FROM device_activity WHERE device_id=? ORDER BY device_activity_id DESC LIMIT 1",
        device_id,
    )
    .await?;
    if !activity.is_null() {
        let route = one(
            pool,
            "SELECT * FROM routes WHERE id_route=? LIMIT 1",
            as_id(&activity["route_id"]),
        )
        .await?;
        let route = if route.is_null() {
            Value::Null
        } else {
            let stops = sqlx::query("SELECT s.* FROM stops s JOIN routes_stops_relationship r ON r.id_stop=s.id_stop WHERE r.id_route=?")
                .bind(as_id(&route["id_route"])).fetch_all(pool).await?
                .into_iter().map(row_json).collect::<Result<Vec<_>, _>>()?;
            let stops: Vec<Value> = stops.into_iter().map(|stop| json!({
                "id_stop":as_id(&stop["id_stop"]), "stop_number":stop["stop_number"],
                "stop_name":stop["stop_name"], "stop_latitude":text(&stop["stop_latitude"]),
                "stop_longitude":text(&stop["stop_longitude"]), "stop_address":stop["stop_address"],
                "status_id":as_id(&stop["status_id"]), "stop_type_id":as_id(&stop["stop_type_id"])
            })).collect();
            json!({"id_route":route["id_route"],"route_number":route["route_number"],"route_name":null,"route_address":route["route_name"],
                "route_type":route["route_type"],"start_time":route["start_time"],"end_time":route["end_time"],
                "shuttle_id":route["shuttle_id"],"overview_polyline":route["overview_polyline"],"stops":stops})
        };
        let users: Vec<i64> = activity["users_in_track"]
            .as_str()
            .unwrap_or("")
            .split(',')
            .filter_map(|id| id.trim().parse().ok())
            .collect();
        activity = json!({"device_activity_id":activity["device_activity_id"],"device_id":0,
            "route_id":if route.is_null() {json!(0)} else {route["id_route"].clone()},
            "route":route,"users_in_track":users,"activity_date":activity["activity_date_millis"]});
    }
    let status = json!({
        "device_id":0,"bus_info":stored["bus_info"],"last_sync":stored["last_sync"],"status_date":null,
        "last_status_update":stored["last_status_update"],"temperature":text(&stored["temperature"]),
        "battery_power_level":stored["battery_power_level"].as_f64().map(|v| v as i64),
        "is_charging":as_id(&stored["is_charging"]) != 0,
        "user_id":as_id(&stored["user_id"]),"latitude":text(&stored["latitude"]),"longitude":text(&stored["longitude"]),
        "speed":text(&stored["speed"]),"accuracy":text(&stored["accuracy"]),"bearing":text(&stored["bearing"]),
        "lag_time":text(&stored["lag_time"]),"installed_app_version":stored["installed_app_version"]
    });
    Ok(
        json!({"driver":driver,"device_id":device_id,"gps_serial":serial,
        "device":{"device_id":device_id,"activity":activity,"status":status,"imei":serial},
        "last_associated_traffic":3,"latitude":null,"longitude":null,"altitude":null,"bearing":null,"accuracy":null,"speed":null,"lag_time":null}),
    )
}
