//! Cloud Biometric/biometricAccess fingerprint enrollment.
use crate::device_sync::{reply, scalar, unsafe_field};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;

const INTERNAL: &str = "Internal Server Error, Please contact with the api administrator";

fn request(body: &Value) -> Result<(&Value, &Value), Value> {
    let parameters = body
        .get("ReaxiumParameters")
        .filter(|value| !value.is_null())
        .ok_or_else(|| reply(json!(4), "Invalid Json Header", json!([])))?;
    for field in ["user_id", "biometricHexaCode"] {
        let value = parameters
            .get(field)
            .filter(|value| !value.is_null())
            .ok_or_else(|| {
                reply(json!(2), &format!("Missing parameter: {field}"), json!([]))
            })?;
        if let Some(field) = unsafe_field(value, field) {
            return Err(reply(
                json!(2),
                &format!("SQL Injection Attack Detected in field {field}"),
                json!([]),
            ));
        }
    }
    Ok((&parameters["user_id"], &parameters["biometricHexaCode"]))
}

pub async fn access(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    // Cloud reads php://input regardless of Content-Type.
    let body = body
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let (user_id, code) = match request(&body) {
        Ok(values) => values,
        Err(response) => return Json(response),
    };
    match save(&pool, user_id, code).await {
        Ok(()) => Json(reply(
            json!(0),
            "Biometric information saved successfully",
            json!([]),
        )),
        Err(error) => {
            tracing::error!(%error, "biometric information save failed");
            Json(reply(json!(3), INTERNAL, json!([])))
        }
    }
}

async fn save(pool: &MySqlPool, user_id: &Value, code: &Value) -> Result<(), sqlx::Error> {
    let user_id = scalar(user_id);
    let code = scalar(code);
    let existing: Option<i64> = sqlx::query_scalar(
        "SELECT CAST(user_access_data_id AS SIGNED) FROM user_access_data WHERE user_id=? AND access_type_id=2 LIMIT 1",
    )
    .bind(&user_id)
    .fetch_optional(pool)
    .await?;
    if let Some(id) = existing {
        sqlx::query("UPDATE user_access_data SET biometric_code=? WHERE user_access_data_id=?")
            .bind(&code)
            .bind(id)
            .execute(pool)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO user_access_data (user_id,access_type_id,biometric_code) VALUES (?,2,?)",
        )
        .bind(&user_id)
        .bind(&code)
        .execute(pool)
        .await?;
    }
    // Cloud performs a separate write, without a transaction or existence check.
    sqlx::query("UPDATE users SET fingerprint='TRUE' WHERE user_id=?")
        .bind(&user_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_validation_and_response_shape() {
        assert_eq!(
            request(&json!({})).unwrap_err(),
            reply(json!(4), "Invalid Json Header", json!([]))
        );
        assert_eq!(
            request(&json!({"ReaxiumParameters":null})).unwrap_err()["ReaxiumResponse"]["code"],
            4
        );
        assert_eq!(
            request(&json!({"ReaxiumParameters":{}})).unwrap_err(),
            reply(json!(2), "Missing parameter: user_id", json!([]))
        );
        assert_eq!(
            request(&json!({"ReaxiumParameters":{"user_id":1}})).unwrap_err(),
            reply(json!(2), "Missing parameter: biometricHexaCode", json!([]))
        );
        assert_eq!(
            request(&json!({"ReaxiumParameters":{"user_id":"1 OR 1=1","biometricHexaCode":"abc"}}))
                .unwrap_err()["ReaxiumResponse"]["code"],
            2
        );
        for code in [json!(""), json!(0), json!("dGVtcGxhdGU=")] {
            let body = json!({"ReaxiumParameters":{
                "user_id":1,"biometricHexaCode":code,"device_id":935
            }});
            assert_eq!(request(&body).unwrap().1, &code);
        }
    }

    #[tokio::test]
    async fn raw_json_validation_on_both_routes() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/Biometric/biometricAccess",
            "/school_bus_cloud/Biometric/biometricAccess",
        ] {
            let app = Router::new()
                .route(path, post(access))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            for (payload, code, message) in [
                ("not JSON", 4, "Invalid Json Header"),
                (
                    r#"{"ReaxiumParameters":{"user_id":1}}"#,
                    2,
                    "Missing parameter: biometricHexaCode",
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
                let body: Value = serde_json::from_slice(
                    &response.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                assert_eq!(body, reply(json!(code), message, json!([])));
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty BIOMETRIC_TEST_DATABASE_URL"]
    async fn mysql_creates_then_replaces_only_first_biometric_record() {
        let pool = MySqlPool::connect(&std::env::var("BIOMETRIC_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE users (user_id BIGINT PRIMARY KEY, fingerprint VARCHAR(10));
             CREATE TABLE user_access_data (user_access_data_id BIGINT AUTO_INCREMENT PRIMARY KEY, user_id BIGINT, access_type_id INT, biometric_code TEXT);
             INSERT INTO users VALUES (1,'FALSE');
             INSERT INTO user_access_data (user_id,access_type_id,biometric_code) VALUES (1,1,'login');",
        )
        .execute(&pool)
        .await
        .unwrap();
        save(&pool, &json!(1), &json!("first")).await.unwrap();
        save(&pool, &json!(1), &json!("second")).await.unwrap();
        let records: Vec<(i32, String)> = sqlx::query_as(
            "SELECT access_type_id, biometric_code FROM user_access_data WHERE user_id=1 ORDER BY user_access_data_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(records, vec![(1, "login".into()), (2, "second".into())]);
        let fingerprint: String =
            sqlx::query_scalar("SELECT fingerprint FROM users WHERE user_id=1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(fingerprint, "TRUE");
    }
}
