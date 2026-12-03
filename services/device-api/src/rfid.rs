//! Cloud RFID card availability, validation, assignment, and reset.
use crate::device_sync::{legacy_row, reply, scalar, unsafe_field};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;

const INVALID_PARAMETERS: &str =
    "Invalid Parameters received, please checkout the api documentation";
const INTERNAL: &str = "Internal Server Error, Please contact with the api administrator";

fn validation_request(body: &Value) -> Result<&Value, Value> {
    let parameters = body
        .get("ReaxiumParameters")
        .filter(|value| !value.is_null())
        .ok_or_else(|| reply(json!(4), "Invalid Json Header", json!([])))?;
    let validation = parameters
        .get("RFIDValidation")
        .filter(|value| !value.is_null())
        .ok_or_else(|| reply(json!(2), INVALID_PARAMETERS, json!([])))?;
    let code = validation
        .get("rfid_code")
        .filter(|value| !value.is_null())
        .ok_or_else(|| reply(json!(2), "Missing parameter: rfid_code", json!([])))?;
    if let Some(field) = unsafe_field(code, "rfid_code") {
        return Err(reply(
            json!(2),
            &format!("SQL Injection Attack Detected in field {field}"),
            json!([]),
        ));
    }
    Ok(code)
}

pub async fn lookup_available_card(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let code = match validation_request(&body) {
        Ok(code) => code,
        Err(response) => return Json(response),
    };
    match card_exists(&pool, code).await {
        Ok(true) => Json(reply(
            json!(10),
            "Card id number already configured.",
            json!([]),
        )),
        Ok(false) => Json(reply(json!(0), "Card number available", json!([]))),
        Err(error) => {
            tracing::error!(%error, "RFID card availability lookup failed");
            Json(reply(json!(3), INTERNAL, json!([])))
        }
    }
}

async fn card_exists(pool: &MySqlPool, code: &Value) -> Result<bool, sqlx::Error> {
    // Cloud checks card use across all access types and statuses.
    let found: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM user_access_data WHERE rfid_code=? LIMIT 1")
            .bind(scalar(code))
            .fetch_optional(pool)
            .await?;
    Ok(found.is_some())
}

pub async fn reset_card(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let code = match validation_request(&body) {
        Ok(code) => code,
        Err(response) => return Json(response),
    };
    match clear_card(&pool, code).await {
        // The trailing space is present in Cloud's actual response message.
        Ok(()) => Json(reply(json!(0), "RFID Card successfully restored ", json!([]))),
        Err(error) => {
            tracing::error!(%error, "RFID card reset failed");
            Json(reply(json!(3), INTERNAL, json!([])))
        }
    }
}

async fn clear_card(pool: &MySqlPool, code: &Value) -> Result<(), sqlx::Error> {
    // Cloud clears all matching rows and succeeds even when there are no matches.
    sqlx::query("UPDATE user_access_data SET rfid_code=NULL WHERE rfid_code=?")
        .bind(scalar(code))
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn validate_card(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let code = match validation_request(&body) {
        Ok(code) => code,
        Err(response) => return Json(response),
    };
    match lookup_card(&pool, code).await {
        Ok(CardLookup::User(user)) => Json(reply(
            json!(0),
            "Card already registered in system",
            json!([user]),
        )),
        Ok(CardLookup::UserMissing) => Json(reply(
            json!(404),
            "The user id of this card is not registered in our system, contact Reaxium Support",
            json!([]),
        )),
        Ok(CardLookup::CardMissing) => Json(reply(
            json!(404),
            "This card is not configured for any user",
            json!([]),
        )),
        Err(error) => {
            tracing::error!(%error, "RFID card validation failed");
            Json(reply(json!(3), INTERNAL, json!([])))
        }
    }
}

enum CardLookup {
    User(Value),
    UserMissing,
    CardMissing,
}

async fn lookup_card(
    pool: &MySqlPool,
    code: &Value,
) -> Result<CardLookup, Box<dyn std::error::Error + Send + Sync>> {
    // Cloud chooses the first card row, regardless of access type or status.
    let access_user: Option<Option<i64>> = sqlx::query_scalar(
        "SELECT CAST(user_id AS SIGNED) FROM user_access_data WHERE rfid_code=? LIMIT 1",
    )
    .bind(scalar(code))
    .fetch_optional(pool)
    .await?;
    let Some(access_user) = access_user else {
        return Ok(CardLookup::CardMissing);
    };
    let Some(user_id) = access_user else {
        return Ok(CardLookup::UserMissing);
    };
    let Some(row) = sqlx::query("SELECT * FROM users WHERE user_id=? LIMIT 1")
        .bind(user_id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(CardLookup::UserMissing);
    };
    let mut user = legacy_row(row)?;
    let business_id = if user["business_id"].is_null() {
        None
    } else {
        Some(scalar(&user["business_id"]))
    };
    user["business"] = match sqlx::query("SELECT * FROM business WHERE business_id=? LIMIT 1")
        .bind(business_id)
        .fetch_optional(pool)
        .await?
    {
        Some(row) => legacy_row(row)?,
        None => Value::Null,
    };
    Ok(CardLookup::User(user))
}

fn request(body: &Value) -> Result<(&Value, &Value), Value> {
    let card = body.get("rfidCardNumber").filter(|value| !value.is_null());
    let user = body.get("user_id").filter(|value| !value.is_null());
    match (card, user) {
        (Some(card), Some(user)) => Ok((card, user)),
        _ => Err(reply(json!(2), INVALID_PARAMETERS, json!([]))),
    }
}

#[derive(Debug)]
enum SaveError {
    AlreadyAssignedToAnotherUser,
    AlreadyAssignedToSameUser,
    Database(sqlx::Error),
}

impl SaveError {
    fn message(&self) -> String {
        match self {
            Self::AlreadyAssignedToAnotherUser =>
                "rfid card number already associated to another user".into(),
            Self::AlreadyAssignedToSameUser =>
                "THe rfid card is already associated with the same user".into(),
            Self::Database(error) => error.to_string(),
        }
    }
}

pub async fn save_information(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    // Cloud reads php://input regardless of Content-Type. Invalid JSON has no fields.
    let body = body
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let (card, user) = match request(&body) {
        Ok(values) => values,
        Err(response) => return Json(response),
    };
    match save(&pool, card, user).await {
        Ok(access) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([access]))),
        Err(error) => {
            let message = error.message();
            if matches!(error, SaveError::Database(_)) {
                tracing::error!(%message, "RFID card association failed");
            }
            // Cloud returns the exception's code; both duplicate-card exceptions use 0.
            Json(reply(json!(0), &message, json!([])))
        }
    }
}

fn same_user(found: i64, requested: &Value) -> bool {
    match requested {
        Value::Number(number) => number.as_f64() == Some(found as f64),
        Value::String(value) => value.trim().parse::<f64>() == Ok(found as f64),
        Value::Bool(value) => *value == (found != 0),
        _ => false,
    }
}

async fn save(pool: &MySqlPool, card: &Value, user: &Value) -> Result<Value, SaveError> {
    let card_code = scalar(card);
    let user_id = scalar(user);
    // Cloud checks every access type and status, and only examines the first match.
    let owner: Option<i64> = sqlx::query_scalar(
        "SELECT CAST(user_id AS SIGNED) FROM user_access_data WHERE rfid_code=? LIMIT 1",
    )
    .bind(&card_code)
    .fetch_optional(pool)
    .await
    .map_err(SaveError::Database)?;
    if let Some(owner) = owner {
        return Err(if same_user(owner, user) {
            SaveError::AlreadyAssignedToSameUser
        } else {
            SaveError::AlreadyAssignedToAnotherUser
        });
    }
    let result = sqlx::query(
        "INSERT INTO user_access_data (user_id,access_type_id,status_id,rfid_code) VALUES (?,3,1,?)",
    )
    .bind(&user_id)
    .bind(&card_code)
    .execute(pool)
    .await
    .map_err(SaveError::Database)?;
    Ok(json!({
        "user_access_data_id": result.last_insert_id(),
        "user_id": user,
        "access_type_id": 3,
        "status_id": 1,
        "rfid_code": card,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn availability_http_aliases_use_cloud_validation_responses() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/RFID/lookupIfIsAvailableRFIDCard",
            "/school_bus_cloud/RFID/lookupIfIsAvailableRFIDCard",
        ] {
            let app = Router::new()
                .route(path, post(lookup_available_card))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            for (payload, code, message) in [
                ("invalid JSON", 4, "Invalid Json Header"),
                (
                    r#"{"ReaxiumParameters":{"RFIDValidation":{}}}"#,
                    2,
                    "Missing parameter: rfid_code",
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
    #[ignore = "requires dedicated empty RFID_AVAILABILITY_TEST_DATABASE_URL"]
    async fn mysql_availability_checks_all_access_types_and_statuses() {
        let pool =
            MySqlPool::connect(&std::env::var("RFID_AVAILABILITY_TEST_DATABASE_URL").unwrap())
                .await
                .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE user_access_data (
                user_access_data_id BIGINT PRIMARY KEY,
                user_id BIGINT, access_type_id INT, status_id INT, rfid_code VARCHAR(100)
             );
             INSERT INTO user_access_data VALUES (1,7,1,0,'TAKEN');",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(card_exists(&pool, &json!("TAKEN")).await.unwrap());
        assert!(!card_exists(&pool, &json!("FREE")).await.unwrap());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_access_data")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn reset_http_aliases_use_cloud_validation_responses() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/RFID/resetAnRfidCardFromSystem",
            "/school_bus_cloud/RFID/resetAnRfidCardFromSystem",
        ] {
            let app = Router::new()
                .route(path, post(reset_card))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            for (payload, code, message) in [
                ("invalid JSON", 4, "Invalid Json Header"),
                (
                    r#"{"ReaxiumParameters":{"RFIDValidation":{}}}"#,
                    2,
                    "Missing parameter: rfid_code",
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
        let success = reply(json!(0), "RFID Card successfully restored ", json!([]));
        assert_eq!(
            success["ReaxiumResponse"]["message"],
            "RFID Card successfully restored "
        );
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty RFID_RESET_TEST_DATABASE_URL"]
    async fn mysql_reset_clears_every_match_and_succeeds_when_absent() {
        let pool = MySqlPool::connect(&std::env::var("RFID_RESET_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE user_access_data (
                user_access_data_id BIGINT PRIMARY KEY,
                user_id BIGINT, access_type_id INT, status_id INT, rfid_code VARCHAR(100)
             );
             INSERT INTO user_access_data VALUES
                (1,7,3,1,'CARD'),(2,8,1,0,'CARD'),(3,9,3,1,'OTHER');",
        )
        .execute(&pool)
        .await
        .unwrap();
        clear_card(&pool, &json!("CARD")).await.unwrap();
        clear_card(&pool, &json!("MISSING")).await.unwrap();
        let rows: Vec<(i64, Option<String>)> = sqlx::query_as(
            "SELECT user_access_data_id,rfid_code FROM user_access_data ORDER BY user_access_data_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![(1, None), (2, None), (3, Some("OTHER".into()))]
        );
    }

    #[test]
    fn card_validation_matches_cloud_envelopes() {
        assert_eq!(
            validation_request(&json!({})).unwrap_err(),
            reply(json!(4), "Invalid Json Header", json!([]))
        );
        assert_eq!(
            validation_request(&json!({"ReaxiumParameters":{}})).unwrap_err(),
            reply(json!(2), INVALID_PARAMETERS, json!([]))
        );
        assert_eq!(
            validation_request(&json!({"ReaxiumParameters":{"RFIDValidation":{}}}))
                .unwrap_err(),
            reply(json!(2), "Missing parameter: rfid_code", json!([]))
        );
        assert_eq!(
            validation_request(&json!({"ReaxiumParameters":{"RFIDValidation":{"rfid_code":"x OR 1=1"}}}))
                .unwrap_err(),
            reply(
                json!(2),
                "SQL Injection Attack Detected in field rfid_code",
                json!([])
            )
        );
        for code in [json!(""), json!(0), json!("CARD-1")] {
            let body = json!({"ReaxiumParameters":{"RFIDValidation":{"rfid_code":code}}});
            assert_eq!(validation_request(&body).unwrap(), &code);
        }
    }

    #[tokio::test]
    async fn validation_http_aliases_accept_raw_json_with_form_content_type() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/RFID/validateRFIDCard",
            "/school_bus_cloud/RFID/validateRFIDCard",
        ] {
            let app = Router::new()
                .route(path, post(validate_card))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            let response = app
                .oneshot(
                    Request::post(path)
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from("invalid JSON"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let body: Value = serde_json::from_slice(
                &response.into_body().collect().await.unwrap().to_bytes(),
            )
            .unwrap();
            assert_eq!(body, reply(json!(4), "Invalid Json Header", json!([])));
        }
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty RFID_VALIDATE_TEST_DATABASE_URL"]
    async fn mysql_validation_returns_user_business_and_missing_cases() {
        let pool = MySqlPool::connect(&std::env::var("RFID_VALIDATE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE user_access_data (
                user_access_data_id BIGINT AUTO_INCREMENT PRIMARY KEY,
                user_id BIGINT, access_type_id INT, status_id INT, rfid_code VARCHAR(100)
             );
             CREATE TABLE users (user_id BIGINT PRIMARY KEY, business_id BIGINT, first_name VARCHAR(100), status_id INT);
             CREATE TABLE business (business_id BIGINT PRIMARY KEY, business_name VARCHAR(100), status_id INT);
             INSERT INTO business VALUES (9,'School',1);
             INSERT INTO users VALUES (7,9,'Ava',0);
             INSERT INTO user_access_data (user_id,access_type_id,status_id,rfid_code)
             VALUES (7,1,0,'FOUND'),(999,3,1,'ORPHAN');",
        )
        .execute(&pool)
        .await
        .unwrap();
        match lookup_card(&pool, &json!("FOUND")).await.unwrap() {
            CardLookup::User(user) => {
                assert_eq!(user["user_id"], 7);
                assert_eq!(user["first_name"], "Ava");
                assert_eq!(user["business"]["business_name"], "School");
            }
            _ => panic!("expected user with business"),
        }
        assert!(matches!(
            lookup_card(&pool, &json!("ORPHAN")).await.unwrap(),
            CardLookup::UserMissing
        ));
        assert!(matches!(
            lookup_card(&pool, &json!("ABSENT")).await.unwrap(),
            CardLookup::CardMissing
        ));
    }

    #[test]
    fn validates_only_presence_and_non_null_values() {
        for body in [
            json!({}),
            json!({"rfidCardNumber":"CARD"}),
            json!({"rfidCardNumber":"CARD","user_id":null}),
            json!({"ReaxiumParameters":{"rfidCardNumber":"CARD","user_id":7}}),
        ] {
            assert_eq!(
                request(&body).unwrap_err(),
                reply(json!(2), INVALID_PARAMETERS, json!([]))
            );
        }
        for (card, user) in [(json!(""), json!(0)), (json!(123), json!("7"))] {
            let body = json!({"rfidCardNumber":card,"user_id":user});
            assert_eq!(request(&body).unwrap(), (&card, &user));
        }
        assert!(same_user(7, &json!("7")));
        assert!(same_user(7, &json!("7.0")));
        assert!(!same_user(7, &json!("8")));
        assert_eq!(
            reply(
                json!(0),
                &SaveError::AlreadyAssignedToAnotherUser.message(),
                json!([])
            ),
            json!({"ReaxiumResponse":{
                "code":0,
                "message":"rfid card number already associated to another user",
                "object":[]
            }})
        );
        assert_eq!(
            SaveError::AlreadyAssignedToSameUser.message(),
            "THe rfid card is already associated with the same user"
        );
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
            "/RFID/saveRFIDInformation",
            "/school_bus_cloud/RFID/saveRFIDInformation",
        ] {
            let app = Router::new()
                .route(path, post(save_information))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            let response = app
                .oneshot(
                    Request::post(path)
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from("invalid JSON"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let body: Value = serde_json::from_slice(
                &response.into_body().collect().await.unwrap().to_bytes(),
            )
            .unwrap();
            assert_eq!(body, reply(json!(2), INVALID_PARAMETERS, json!([])));
        }
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty RFID_TEST_DATABASE_URL"]
    async fn mysql_inserts_active_access_and_rejects_duplicate_cards() {
        let pool = MySqlPool::connect(&std::env::var("RFID_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE user_access_data (
                user_access_data_id BIGINT AUTO_INCREMENT PRIMARY KEY,
                user_id BIGINT, access_type_id INT, status_id INT, rfid_code VARCHAR(100)
             );
             INSERT INTO user_access_data (user_id,access_type_id,status_id,rfid_code)
             VALUES (8,1,0,'OLD');",
        )
        .execute(&pool)
        .await
        .unwrap();
        let access = save(&pool, &json!("NEW"), &json!(7)).await.unwrap();
        assert_eq!(access["user_id"], 7);
        assert_eq!(access["access_type_id"], 3);
        assert_eq!(access["status_id"], 1);
        assert_eq!(access["rfid_code"], "NEW");
        assert!(access["user_access_data_id"].as_u64().unwrap() > 0);
        assert!(matches!(
            save(&pool, &json!("NEW"), &json!("7")).await,
            Err(SaveError::AlreadyAssignedToSameUser)
        ));
        assert!(matches!(
            save(&pool, &json!("NEW"), &json!(8)).await,
            Err(SaveError::AlreadyAssignedToAnotherUser)
        ));
        assert!(matches!(
            save(&pool, &json!("OLD"), &json!(7)).await,
            Err(SaveError::AlreadyAssignedToAnotherUser)
        ));
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_access_data")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 2);
    }
}
