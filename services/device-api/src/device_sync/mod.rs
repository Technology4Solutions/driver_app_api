//! Cloud legacy reference-data download and offline event upload (separate from fast sync).
mod repository;
pub(crate) use repository::object as legacy_row;
mod upload;
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
pub use upload::synchronize_access;

pub(crate) fn reply(code: Value, message: &str, object: Value) -> Value {
    json!({"ReaxiumResponse":{"code":code,"message":message,"object":object}})
}
fn validate(body: &Value) -> Result<&Value, Value> {
    validate_fields(body, &["device_id", "device_token"])
}
fn validate_fields<'a>(body: &'a Value, required: &[&str]) -> Result<&'a Value, Value> {
    validate_named_fields(body, "ReaxiumDevice", required)
}
pub(crate) fn validate_named_fields<'a>(
    body: &'a Value,
    namespace: &str,
    required: &[&str],
) -> Result<&'a Value, Value> {
    let invalid = || reply(json!(4), "Invalid Json Header", json!([]));
    let parameters = body
        .get("ReaxiumParameters")
        .filter(|p| p.is_object())
        .ok_or_else(invalid)?;
    let request = parameters
        .get(namespace)
        .filter(|p| p.is_object() || p.is_array())
        .ok_or_else(invalid)?;
    for &field in required {
        let Some(value) = request.get(field).filter(|v| !v.is_null()) else {
            return Err(reply(
                json!("1"),
                &format!("Missing parameter: {field}"),
                json!([]),
            ));
        };
        if let Some(field) = unsafe_field(value, field) {
            return Err(reply(
                json!("1"),
                &format!("SQL Injection Attack Detected in field {field}"),
                json!([]),
            ));
        }
    }
    Ok(request)
}
pub(crate) fn unsafe_field(value: &Value, field: &str) -> Option<String> {
    match value {
        Value::Object(map) => map.iter().find_map(|(key, value)| unsafe_field(value, key)),
        Value::Array(values) => values
            .iter()
            .enumerate()
            .find_map(|(index, v)| unsafe_field(v, &index.to_string())),
        Value::String(value) => {
            if [
                "message_text",
                "description",
                "body",
                "content",
                "notes",
                "html",
                "email_body",
            ]
            .contains(&field)
            {
                return None;
            }
            use std::sync::OnceLock;
            static PATTERNS: OnceLock<Vec<regex::Regex>> = OnceLock::new();
            let patterns = PATTERNS.get_or_init(|| {
                [
                    r#"(?i)(['\"]).*?(or|and)\s+['\"]?.*?=.*?(['\"])?"#,
                    r"(?i)\bunion\s+select\b",
                    r"(?i);\s*(drop|delete|truncate|insert|update)\s+",
                    r#"(?i)(['\"]).*(--|#|/\*).*"#,
                    r"(?i)\bor\s+1\s*=\s*1\b",
                ]
                .iter()
                .map(|p| regex::Regex::new(p).expect("Cloud validation regex"))
                .collect()
            });
            patterns
                .iter()
                .any(|p| p.is_match(value.trim()))
                .then(|| field.to_owned())
        }
        _ => None,
    }
}
// PHP does not impose numeric/positive/nonempty validation on these fields.
pub(crate) fn scalar(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null | Value::Bool(false) => String::new(),
        Value::Bool(true) => "1".into(),
        _ => value.to_string(),
    }
}
pub async fn synchronize_device_access(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    // Cloud decodes php://input regardless of Content-Type. Invalid JSON becomes
    // a missing-header response, rather than Axum's JSON/media-type rejection.
    let body: Value = match body
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    {
        Some(body) => body,
        None => return Json(reply(json!(4), "Invalid Json Header", json!([]))),
    };
    let request = match validate(&body) {
        Ok(request) => request,
        Err(error) => return Json(error),
    };
    match repository::synchronize(&pool, request).await {
        Ok(data) => Json(reply(
            json!(0),
            "SUCCESSFUL REQUEST",
            json!([{"deviceData":data}]),
        )),
        Err(error) => {
            // Do not log the returned credential dataset or push token.
            tracing::error!(error=%error,"device access synchronization failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn legacy_http_validation_envelopes_and_form_content_type() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        let app = Router::new()
            .route("/sync", post(synchronize_device_access))
            .layer(Extension(pool))
            .layer(Extension(crate::auth_sessions::Identity {
                user_id: 1,
                session_id: "test".into(),
            }));
        for (body, code, message) in [
            ("not JSON", json!(4), "Invalid Json Header"),
            (
                r#"{"ReaxiumParameters":{"ReaxiumDevice":{"device_id":935}}}"#,
                json!("1"),
                "Missing parameter: device_token",
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::post("/sync")
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let value: Value =
                serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            assert_eq!(value["ReaxiumResponse"]["code"], code);
            assert_eq!(value["ReaxiumResponse"]["message"], message);
            assert_eq!(value["ReaxiumResponse"]["object"], json!([]));
        }
    }

    #[test]
    fn cloud_namespace_and_presence_validation() {
        for body in [
            json!({}),
            json!({"ReaxiumParameters":{}}),
            json!({"ReaxiumParameters":{"Synchro":{}}}),
        ] {
            assert_eq!(validate(&body).unwrap_err()["ReaxiumResponse"]["code"], 4);
        }
        let mut body = json!({"ReaxiumParameters":{"ReaxiumDevice":{}}});
        assert_eq!(
            validate(&body).unwrap_err()["ReaxiumResponse"]["message"],
            "Missing parameter: device_id"
        );
        body["ReaxiumParameters"]["ReaxiumDevice"]["device_id"] = json!(935);
        assert_eq!(
            validate(&body).unwrap_err()["ReaxiumResponse"]["message"],
            "Missing parameter: device_token"
        );
        body["ReaxiumParameters"]["ReaxiumDevice"]["device_token"] = json!("");
        assert!(validate(&body).is_ok());
    }
    #[test]
    fn cloud_sanitization_only_checks_required_parameters() {
        let mut body = json!({"ReaxiumParameters":{"ReaxiumDevice":{"device_id":"935 OR 1=1","device_token":"push"}}});
        assert_eq!(validate(&body).unwrap_err()["ReaxiumResponse"]["code"], "1");
        body["ReaxiumParameters"]["ReaxiumDevice"]["device_id"] = json!("935");
        body["ReaxiumParameters"]["ReaxiumDevice"]["last_sync"] = json!("not a date");
        assert!(validate(&body).is_ok());
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod database_tests;
