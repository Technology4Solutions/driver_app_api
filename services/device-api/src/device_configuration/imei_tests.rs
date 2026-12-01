use super::*;
use axum::{body::Body, http::Request, routing::post, Router};
use http_body_util::BodyExt;
use sqlx::mysql::MySqlPoolOptions;
use tower::ServiceExt;

fn application(pool: MySqlPool) -> Router {
    Router::new()
        .route("/device/Device/config", post(config))
        .route("/school_bus_cloud/device/Device/config", post(config))
        .layer(Extension(pool))
        .layer(Extension(crate::auth_sessions::Identity {
            user_id: 23422,
            session_id: "imei-config-test".into(),
        }))
}
async fn post_body(app: Router, path: &str, body: &str) -> Value {
    let response = app
        .oneshot(
            Request::post(path)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}
#[test]
fn imei_validation_uses_the_actual_validation_message() {
    for (body, message) in [
        (json!({}), "Invalid Json Header"),
        (
            json!({"ReaxiumParameters":{"ReaXiumDevice":{"device_imei":"SERIAL-935"}}}),
            "Invalid Json Header",
        ),
        (
            json!({"ReaxiumParameters":{"Device":{}}}),
            "Missing parameter: device_imei",
        ),
        (
            json!({"ReaxiumParameters":{"Device":{"device_imei":null}}}),
            "Missing parameter: device_imei",
        ),
        (
            json!({"ReaxiumParameters":{"Device":{"device_imei":"x UNION SELECT y"}}}),
            "SQL Injection Attack Detected in field device_imei",
        ),
    ] {
        assert_eq!(
            imei_request(&body).unwrap_err(),
            reply(json!(3), message, json!([]))
        );
    }
    assert!(imei_request(&json!({"ReaxiumParameters":{"Device":{"device_imei":""}}})).is_ok());
    assert!(imei_request(
        &json!({"ReaxiumParameters":{"Device":{"device_imei":"SERIAL-935","device_id":-1}}})
    )
    .is_ok());
}
#[tokio::test]
async fn imei_http_validation_and_form_headers_do_not_require_database_access() {
    let pool = MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    for path in [
        "/device/Device/config",
        "/school_bus_cloud/device/Device/config",
    ] {
        for (body, message) in [
            ("not JSON", "Invalid Json Header"),
            (
                r#"{"ReaxiumParameters":{"Device":{}}}"#,
                "Missing parameter: device_imei",
            ),
        ] {
            assert_eq!(
                post_body(application(pool.clone()), path, body).await,
                reply(json!(3), message, json!([]))
            );
        }
    }
}
#[tokio::test]
#[ignore = "requires a dedicated empty DEVICE_IMEI_CONFIG_TEST_DATABASE_URL schema"]
async fn imei_config_preserves_settings_first_and_the_preupdate_snapshot() {
    let url = std::env::var("DEVICE_IMEI_CONFIG_TEST_DATABASE_URL")
        .expect("dedicated IMEI config test schema");
    let pool = MySqlPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&pool)
        .await
        .unwrap();
    for serial in ["MISSING", "SERIAL-936"] {
        assert_eq!(
            configure_by_imei(&pool, &json!({"device_imei":serial}))
                .await
                .unwrap_err()
                .to_string(),
            "Invalid Data"
        );
    }
    let parameters = json!({"device_imei":"SERIAL-935","device_id":936,"business_id":468,"device_token":"MUST-NOT-BE-SAVED"});
    assert_eq!(
        configure_by_imei(&pool, &parameters)
            .await
            .unwrap_err()
            .to_string(),
        "Device without settings, cant be configured properly"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT configured FROM reaxium_device WHERE device_id=935")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    sqlx::raw_sql("RENAME TABLE device_settings_by_business TO unavailable_settings")
        .execute(&pool)
        .await
        .unwrap();
    assert!(configure_by_imei(&pool, &parameters).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT configured FROM reaxium_device WHERE device_id=935")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    sqlx::raw_sql("RENAME TABLE unavailable_settings TO device_settings_by_business; INSERT INTO device_settings_by_business VALUES(2,1,'mode','school-bus'),(3,1,'nullable',NULL);").execute(&pool).await.unwrap();
    let response = post_body(
        application(pool.clone()),
        "/device/Device/config",
        &json!({"ReaxiumParameters":{"Device":parameters}}).to_string(),
    )
    .await;
    assert_eq!(response["ReaxiumResponse"]["code"], 0);
    assert_eq!(response["ReaxiumResponse"]["message"], "SUCCESSFUL REQUEST");
    assert_eq!(
        response["ReaxiumResponse"]["object"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let device = &response["ReaxiumResponse"]["object"][0];
    assert_eq!(device["device_id"], 935); // request's device_id is ignored
    assert_eq!(device["configured"], 0); // deliberately the pre-update value
    assert_eq!(device["status_id"], 1);
    assert_eq!(device["business_id"], 468);
    assert_eq!(device["internal_note"], "Return every device field");
    assert_eq!(device["device_extra"], json!({"retained":true}));
    assert_eq!(device["device_token"], "ORIGINAL-PUSH");
    assert_eq!(device["created_at"], "2026-11-28T11:30:03+00:00");
    assert_eq!(device["last_update"], "2026-11-28T11:30:03+00:00");
    let settings = device["device_settings"].as_array().unwrap();
    assert_eq!(settings.len(), 2);
    assert!(settings.contains(&json!({"setting_name":"mode","setting_value":"school-bus"})));
    assert!(settings.contains(&json!({"setting_name":"nullable","setting_value":null})));
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT configured FROM reaxium_device WHERE device_id=935")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    for path in [
        "/device/Device/config",
        "/school_bus_cloud/device/Device/config",
    ] {
        let repeated = post_body(
            application(pool.clone()),
            path,
            &json!({"ReaxiumParameters":{"Device":{"device_imei":"SERIAL-935"}}}).to_string(),
        )
        .await;
        assert_eq!(repeated["ReaxiumResponse"]["object"][0]["configured"], 1);
    }
    for serial in ["SERIAL-937", "", "ZERO"] {
        assert!(configure_by_imei(&pool, &json!({"device_imei":serial}))
            .await
            .is_ok());
    }
    // Duplicate active serials retain first-result semantics, but only one ID is updated.
    sqlx::raw_sql("INSERT INTO reaxium_device(device_id,device_serial,status_id,configured) VALUES(940,'DUPLICATE-SERIAL',1,0),(941,'DUPLICATE-SERIAL',1,0);").execute(&pool).await.unwrap();
    let duplicate = configure_by_imei(&pool, &json!({"device_imei":"DUPLICATE-SERIAL"}))
        .await
        .unwrap();
    assert!([json!(940), json!(941)].contains(&duplicate["device_id"]));
    assert_eq!(duplicate["configured"], 0);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM reaxium_device WHERE device_serial='DUPLICATE-SERIAL' AND configured=1").fetch_one(&pool).await.unwrap(),1);
    // A failed final update clears the response and leaves the flag unchanged.
    sqlx::raw_sql("UPDATE reaxium_device SET configured=0 WHERE device_id=935; CREATE TRIGGER reject_config BEFORE UPDATE ON reaxium_device FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='reject config update';").execute(&pool).await.unwrap();
    let failure = post_body(
        application(pool.clone()),
        "/device/Device/config",
        &json!({"ReaxiumParameters":{"Device":parameters}}).to_string(),
    )
    .await;
    assert_eq!(failure["ReaxiumResponse"]["code"], 3);
    assert_eq!(failure["ReaxiumResponse"]["object"], json!([]));
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT configured FROM reaxium_device WHERE device_id=935")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    sqlx::raw_sql("DROP TRIGGER reject_config; CREATE TRIGGER ignore_config BEFORE UPDATE ON reaxium_device FOR EACH ROW SET NEW.configured=OLD.configured;").execute(&pool).await.unwrap();
    assert_eq!(
        configure_by_imei(&pool, &parameters).await.unwrap()["configured"],
        0
    ); // no affected-row assertion
    sqlx::raw_sql("DROP TRIGGER ignore_config; CREATE TRIGGER change_snapshot BEFORE UPDATE ON reaxium_device FOR EACH ROW SET NEW.status_id=0,NEW.device_serial='CHANGED-SERIAL',NEW.device_label='Changed';").execute(&pool).await.unwrap();
    let snapshot = configure_by_imei(&pool, &parameters).await.unwrap();
    assert_eq!(snapshot["configured"], 0);
    assert_eq!(snapshot["status_id"], 1);
    assert_eq!(snapshot["device_serial"], "SERIAL-935");
    assert_eq!(snapshot["device_label"], "Device label");
    let actual = sqlx::query(
        "SELECT configured,status_id,device_serial FROM reaxium_device WHERE device_id=935",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    use sqlx::Row;
    assert_eq!(actual.get::<i32, _>("configured"), 1);
    assert_eq!(actual.get::<i32, _>("status_id"), 0);
    assert_eq!(actual.get::<String, _>("device_serial"), "CHANGED-SERIAL");
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT CAST(last_sync AS CHAR) FROM device_status WHERE device_id=935"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        "2000-01-01 00:00:00"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT id_route FROM device_activity WHERE device_id=935")
            .fetch_one(&pool)
            .await
            .unwrap(),
        77
    );
    pool.close().await;
}
