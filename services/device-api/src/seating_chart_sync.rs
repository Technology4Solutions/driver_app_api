//! Cloud seating_chart/SeatingChart/sync: persist an upload for the Cloud worker.
use crate::device_sync::{reply, scalar, validate_named_fields};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use chrono::Utc;
use chrono_tz::America::New_York;
use serde_json::{json, Value};
use sqlx::MySqlPool;

pub async fn sync(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    // Cloud reads php://input as JSON even when the Content-Type says form data.
    let body = body
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or(Value::Null);
    let request = match validate_named_fields(
        &body,
        "SeatingChart",
        &["busNumber", "seatsOutOfSync"],
    ) {
        Ok(request) => request,
        Err(response) => return failure(message(&response)),
    };
    let seats = &request["seatsOutOfSync"];
    if !seats.is_array() && !seats.is_object() {
        return failure(format!(
            "count(): Argument #1 ($value) must be of type Countable|array, {} given",
            php_type(seats)
        ));
    }
    let bus_number = scalar(&request["busNumber"]);
    let message = seats.to_string();
    let created_at = Utc::now()
        .with_timezone(&New_York)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let saved = sqlx::query(
        "INSERT INTO seating_chart_message (bus_number, message, created_at, processed_at) VALUES (?, ?, ?, NULL)",
    )
    .bind(&bus_number)
    .bind(&message)
    .bind(created_at)
    .execute(&pool)
    .await;
    match saved {
        Ok(_) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([]))),
        Err(error) => {
            tracing::error!(%error, "seating chart upload failed");
            failure(error.to_string())
        }
    }
}

fn message(response: &Value) -> String {
    response["ReaxiumResponse"]["message"]
        .as_str()
        .unwrap_or("Invalid request")
        .to_owned()
}

fn failure(message: String) -> Json<Value> {
    Json(reply(json!(3), &message, json!([])))
}

fn php_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(number) if number.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "string",
        Value::Array(_) | Value::Object(_) => "array",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, routing::post, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[tokio::test]
    async fn invalid_requests_use_cloud_error_envelope_on_both_routes() {
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/seating_chart/SeatingChart/sync",
            "/school_bus_cloud/seating_chart/SeatingChart/sync",
        ] {
            let app = Router::new()
                .route(path, post(sync))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            for (payload, expected) in [
                ("bad JSON", "Invalid Json Header"),
                (
                    r#"{"ReaxiumParameters":{"SeatingChart":{}}}"#,
                    "Missing parameter: busNumber",
                ),
                (
                    r#"{"ReaxiumParameters":{"SeatingChart":{"busNumber":"BUS-1"}}}"#,
                    "Missing parameter: seatsOutOfSync",
                ),
                (
                    r#"{"ReaxiumParameters":{"SeatingChart":{"busNumber":"BUS-1","seatsOutOfSync":"bad"}}}"#,
                    "count(): Argument #1 ($value) must be of type Countable|array, string given",
                ),
            ] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::post(path)
                            .header("content-type", "application/x-www-form-urlencoded")
                            .body(Body::from(payload))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
                let actual: Value = serde_json::from_slice(
                    &response.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                assert_eq!(actual, reply(json!(3), expected, json!([])));
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty SEATING_CHART_SYNC_TEST_DATABASE_URL"]
    async fn mysql_enqueues_original_seats_without_applying_them() {
        let pool = MySqlPool::connect(
            &std::env::var("SEATING_CHART_SYNC_TEST_DATABASE_URL").unwrap(),
        )
        .await
        .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE seating_chart_message (
                seating_chart_message_id INT AUTO_INCREMENT PRIMARY KEY,
                bus_number VARCHAR(200) NOT NULL,
                message LONGTEXT,
                created_at DATETIME NOT NULL,
                processed_at DATETIME DEFAULT NULL
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        let app = Router::new()
            .route("/seating_chart/SeatingChart/sync", post(sync))
            .layer(Extension(pool.clone()))
            .layer(Extension(crate::auth_sessions::Identity {
                user_id: 1,
                session_id: "test".into(),
            }));
        let payload = json!({"ReaxiumParameters":{"SeatingChart":{
            "busNumber":"BUS-1",
            "seatsOutOfSync":[{"routeId":7,"number":2,"lastUpdate":"2026-12-01 12:00:00"}]
        }}});
        let response = app
            .oneshot(
                Request::post("/seating_chart/SeatingChart/sync")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let actual: Value = serde_json::from_slice(
            &response.into_body().collect().await.unwrap().to_bytes(),
        )
        .unwrap();
        assert_eq!(actual, reply(json!(0), "SUCCESSFUL REQUEST", json!([])));
        let row: (String, String, String, Option<String>) = sqlx::query_as(
            "SELECT bus_number,message,CAST(created_at AS CHAR),CAST(processed_at AS CHAR) FROM seating_chart_message",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(row.0, "BUS-1");
        assert_eq!(serde_json::from_str::<Value>(&row.1).unwrap(), payload["ReaxiumParameters"]["SeatingChart"]["seatsOutOfSync"]);
        assert!(row.2.len() == 19);
        assert_eq!(row.3, None);
    }
}
