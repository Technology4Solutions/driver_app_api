//! Cloud offline replay: intentionally saves only the final supplied location.
use crate::device_sync::{reply, scalar, validate_named_fields};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn request(body: &Value) -> Result<&Value, String> {
    validate_named_fields(
        body,
        "DeviceStatus",
        &["device_imei", "user_id", "locations"],
    )
    .map_err(|e| {
        e["ReaxiumResponse"]["message"]
            .as_str()
            .unwrap_or("Invalid Json Header")
            .to_owned()
    })
}

pub async fn report(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let result = match request(&body) {
        Ok(parameters) => save(&pool, parameters).await,
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(()) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([]))),
        Err(error) => {
            tracing::error!(%error, "offline device location report failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}

fn last_location(parameters: &Value) -> Result<&Value, Error> {
    let locations = &parameters["locations"];
    // PHP sizeof() accepts arrays (including associative arrays), not scalars.
    let size = match locations {
        Value::Array(a) => a.len(),
        Value::Object(o) => o.len(),
        _ => return Err("count(): Argument #1 ($value) must be of type Countable|array".into()),
    };
    let index = size as i64 - 1;
    let location = match locations {
        Value::Array(a) => a.get(index as usize),
        Value::Object(o) => o.get(&index.to_string()),
        _ => None,
    }
    .ok_or_else(|| format!("Undefined array key {index}"))?;
    // Cloud accesses these keys in this order; it has no coordinate/range checks.
    for key in [
        "latitude",
        "longitude",
        "speed",
        "bearing",
        "accuracy",
        "lag_time",
        "is_simulated",
        "location_date",
    ] {
        if location.get(key).is_none() {
            return Err(format!("Undefined array key \"{key}\"").into());
        }
    }
    Ok(location)
}

async fn save(pool: &MySqlPool, parameters: &Value) -> Result<(), Error> {
    // Cloud evaluates sizeof(locations) before looking up the device.
    if !parameters["locations"].is_array() && !parameters["locations"].is_object() {
        return Err("count(): Argument #1 ($value) must be of type Countable|array".into());
    }
    let id: Option<i64> = sqlx::query_scalar("SELECT CAST(device_id AS SIGNED) FROM reaxium_device WHERE device_serial=? AND status_id=1 LIMIT 1")
        .bind(scalar(&parameters["device_imei"])).fetch_optional(pool).await?;
    let id = id.ok_or("Invalid Device Location Data")?;
    let location = last_location(parameters)?;
    // One insert is atomic; no status/activity writes, notifications, or deduplication.
    let mut query = sqlx::query("INSERT INTO device_location (device_id,user_id,latitude,longitude,speed,bearing,accuracy,lag_time,is_simulation,is_reported_in_bulk,date_location) VALUES (?,?,?,?,?,?,?,?,?,1,?)")
        .bind(id).bind(scalar(&parameters["user_id"]));
    for key in [
        "latitude",
        "longitude",
        "speed",
        "bearing",
        "accuracy",
        "lag_time",
        "is_simulated",
        "location_date",
    ] {
        query = query.bind(if location[key].is_null() {
            None
        } else {
            Some(scalar(&location[key]))
        });
    }
    query.execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_cloud_envelope_and_preserves_last_element_behavior() {
        assert_eq!(request(&json!({})).unwrap_err(), "Invalid Json Header");
        assert_eq!(
            request(&json!({"ReaxiumParameters":{"DeviceStatus":{}}})).unwrap_err(),
            "Missing parameter: device_imei"
        );
        let location = json!({"latitude":1,"longitude":2,"speed":3,"bearing":4,"accuracy":5,"lag_time":0,"is_simulated":0,"location_date":"2026-12-01 10:00:00"});
        let body = json!({"ReaxiumParameters":{"DeviceStatus":{"device_imei":"serial","user_id":23422,"locations":[{},location]}}});
        let p = request(&body).unwrap();
        assert_eq!(last_location(p).unwrap(), &location);
        assert!(last_location(&json!({"locations":[]})).is_err());
        assert!(last_location(&json!({"locations":[{}]})).is_err());
        let malicious = json!({"ReaxiumParameters":{"DeviceStatus":{"device_imei":"x UNION SELECT y","user_id":1,"locations":[]}}});
        assert_eq!(
            request(&malicious).unwrap_err(),
            "SQL Injection Attack Detected in field device_imei"
        );
    }
    #[tokio::test]
    async fn raw_json_validation_returns_http_200_on_both_aliases() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/device/DeviceStatus/reportOffLineDeviceLocations",
            "/school_bus_cloud/device/DeviceStatus/reportOffLineDeviceLocations",
        ] {
            let app = Router::new()
                .route(path, post(report))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 23422,
                    session_id: "offline-test".into(),
                }));
            let response = app
                .oneshot(
                    Request::post(path)
                        .header("Content-Type", "application/x-www-form-urlencoded")
                        .body(Body::from("bad JSON"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let body: Value =
                serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            assert_eq!(body, reply(json!(3), "Invalid Json Header", json!([])));
        }
    }
    #[tokio::test]
    #[ignore = "requires dedicated empty OFFLINE_LOCATION_TEST_DATABASE_URL"]
    async fn mysql_last_only_retries_and_inactive_devices() {
        let pool =
            MySqlPool::connect(&std::env::var("OFFLINE_LOCATION_TEST_DATABASE_URL").unwrap())
                .await
                .unwrap();
        sqlx::raw_sql("CREATE TABLE reaxium_device(device_id BIGINT PRIMARY KEY,device_serial VARCHAR(100),status_id INT); INSERT INTO reaxium_device VALUES (935,'active',1),(936,'inactive',0); CREATE TABLE device_location(device_location_id BIGINT AUTO_INCREMENT PRIMARY KEY,device_id BIGINT,user_id BIGINT,latitude DOUBLE,longitude DOUBLE,speed DOUBLE,bearing DOUBLE,accuracy DOUBLE,lag_time DOUBLE,is_simulation INT,is_reported_in_bulk INT,date_location DATETIME)").execute(&pool).await.unwrap();
        let mut p = json!({"device_imei":"active","user_id":23422,"locations":[{}, {"latitude":28.5,"longitude":-81.3,"speed":25,"bearing":90,"accuracy":5,"lag_time":0,"is_simulated":0,"location_date":"2026-12-01 10:00:00"}]});
        save(&pool, &p).await.unwrap();
        save(&pool, &p).await.unwrap();
        let rows: Vec<(i64,i64,f64,i32,String)> = sqlx::query_as("SELECT device_id,user_id,latitude,is_reported_in_bulk,CAST(date_location AS CHAR) FROM device_location ORDER BY device_location_id").fetch_all(&pool).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], (935, 23422, 28.5, 1, "2026-12-01 10:00:00".into()));
        for serial in ["inactive", "missing"] {
            p["device_imei"] = json!(serial);
            assert_eq!(
                save(&pool, &p).await.unwrap_err().to_string(),
                "Invalid Device Location Data"
            );
        }
        p["device_imei"] = json!("active");
        p["locations"] = json!([]);
        assert!(save(&pool, &p).await.is_err());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM device_location")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 2);
    }
}
