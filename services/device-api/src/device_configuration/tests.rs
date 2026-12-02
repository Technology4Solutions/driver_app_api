use super::*;
use axum::{body::Body, http::Request, routing::post, Router};
use http_body_util::BodyExt;
use sqlx::mysql::MySqlPoolOptions;
use tower::ServiceExt;

fn application(pool: MySqlPool) -> Router {
    Router::new()
        .route("/ReaXiumDevice/downloadDeviceConfiguration", post(download))
        .route(
            "/school_bus_cloud/ReaXiumDevice/downloadDeviceConfiguration",
            post(download),
        )
        .layer(Extension(pool))
        .layer(Extension(crate::auth_sessions::Identity {
            user_id: 23422,
            session_id: "configuration-test".into(),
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
fn legacy_validation_failure_uses_the_default_response_bug() {
    for body in [
        json!(null),
        json!({}),
        json!({"ReaxiumParameters":{}}),
        json!({"ReaxiumParameters":{"ReaxiumDevice":{"device_id":935,"device_imei":"SERIAL-935"}}}),
        json!({"ReaxiumParameters":{"ReaXiumDevice":{"device_id":935}}}),
        json!({"ReaxiumParameters":{"ReaXiumDevice":{"device_imei":"SERIAL-935"}}}),
        json!({"ReaxiumParameters":{"ReaXiumDevice":{"device_id":null,"device_imei":"SERIAL-935"}}}),
        json!({"ReaxiumParameters":{"ReaXiumDevice":{"device_id":935,"device_imei":null}}}),
        json!({"ReaxiumParameters":{"ReaXiumDevice":{"device_id":"1 OR 1=1","device_imei":"SERIAL-935"}}}),
        json!({"ReaxiumParameters":{"ReaXiumDevice":{"device_id":935,"device_imei":"x UNION SELECT y"}}}),
    ] {
        assert_eq!(
            request(&body).unwrap_err(),
            reply(json!(3), "Undefined index: device_id", json!([]))
        );
    }
}
#[test]
fn presence_checks_do_not_add_positive_id_or_nonempty_serial_rules() {
    for id in [json!(935), json!("935"), json!(0), json!("")] {
        assert!(request(
            &json!({"ReaxiumParameters":{"ReaXiumDevice":{"device_id":id,"device_imei":""}}})
        )
        .is_ok());
    }
}
#[tokio::test]
async fn malformed_and_incomplete_requests_preserve_http_200_without_database_access() {
    let pool = MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    for path in [
        "/ReaXiumDevice/downloadDeviceConfiguration",
        "/school_bus_cloud/ReaXiumDevice/downloadDeviceConfiguration",
    ] {
        for body in [
            "not JSON",
            r#"{"ReaxiumParameters":{"ReaXiumDevice":{"device_id":935}}}"#,
        ] {
            assert_eq!(
                post_body(application(pool.clone()), path, body).await,
                reply(json!(3), "Undefined index: device_id", json!([]))
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires a dedicated empty DEVICE_CONFIGURATION_TEST_DATABASE_URL schema"]
async fn cloud_configuration_checks_response_settings_and_committed_failure_side_effects() {
    let url = std::env::var("DEVICE_CONFIGURATION_TEST_DATABASE_URL")
        .expect("dedicated configuration test schema");
    let pool = MySqlPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let parameters = json!({"device_id":935,"device_imei":"SERIAL-935","business_id":468,"device_token":"MUST-NOT-BE-SAVED"});
    for parameters in [
        json!({"device_id":999,"device_imei":"SERIAL-935"}),
        json!({"device_id":935,"device_imei":"WRONG-SERIAL"}),
        json!({"device_id":935,"device_imei":"SERIAL-937"}),
        json!({"device_id":936,"device_imei":"SERIAL-936"}),
    ] {
        assert_eq!(
            configure(&pool, &parameters).await.unwrap_err().to_string(),
            "Device is not allowed to be configured"
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT configured FROM reaxium_device WHERE device_id=935")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    // Business 468 has settings, but only hardcoded business 1 is read.
    assert_eq!(
        configure(&pool, &parameters).await.unwrap_err().to_string(),
        "Device without settings, cant be configured properly"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT configured FROM reaxium_device WHERE device_id=935")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    sqlx::raw_sql("UPDATE reaxium_device SET configured=0 WHERE device_id=935; INSERT INTO device_settings_by_business VALUES(2,1,'mode','school-bus'),(3,1,'nullable',NULL);").execute(&pool).await.unwrap();
    let device = configure(&pool, &parameters).await.unwrap();
    assert_eq!(device["device_id"], 935);
    assert_eq!(device["configured"], 1);
    assert_eq!(device["business_id"], 468);
    assert_eq!(device["device_serial"], "SERIAL-935");
    assert_eq!(device["device_label"], "Device label");
    assert_eq!(device["internal_note"], "Return every device field");
    assert_eq!(device["device_extra"], json!({"retained":true}));
    assert_eq!(device["device_token"], "ORIGINAL-PUSH");
    assert_eq!(device["created_at"], "2026-11-28T11:30:03+00:00");
    assert_eq!(device["last_update"], "2026-11-28T11:30:03+00:00");
    let settings = device["device_settings"].as_array().unwrap();
    assert_eq!(settings.len(), 2);
    assert!(settings.contains(&json!({"setting_name":"mode","setting_value":"school-bus"})));
    assert!(settings.contains(&json!({"setting_name":"nullable","setting_value":null})));
    assert_eq!(configure(&pool, &parameters).await.unwrap(), device); // repeated configuration allowed
    for (id, serial) in [(937, "SERIAL-937"), (938, ""), (0, "ZERO")] {
        assert_eq!(
            configure(
                &pool,
                &json!({"device_id":id.to_string(),"device_imei":serial})
            )
            .await
            .unwrap()["configured"],
            1
        );
    }
    for path in [
        "/ReaXiumDevice/downloadDeviceConfiguration",
        "/school_bus_cloud/ReaXiumDevice/downloadDeviceConfiguration",
    ] {
        let response = post_body(
            application(pool.clone()),
            path,
            &json!({"ReaxiumParameters":{"ReaXiumDevice":parameters}}).to_string(),
        )
        .await;
        assert_eq!(
            response,
            reply(json!(0), "SUCCESSFUL REQUEST", json!([device.clone()]))
        );
    }
    // Cloud does not inspect affected rows or require configured=1 on re-read.
    sqlx::raw_sql("UPDATE reaxium_device SET configured=0 WHERE device_id=935; CREATE TRIGGER ignore_config_flag BEFORE UPDATE ON reaxium_device FOR EACH ROW SET NEW.configured=OLD.configured;").execute(&pool).await.unwrap();
    assert_eq!(
        configure(&pool, &parameters).await.unwrap()["configured"],
        0
    );
    sqlx::raw_sql("DROP TRIGGER ignore_config_flag")
        .execute(&pool)
        .await
        .unwrap();
    // Device information is re-read by ID only, even if a concurrent change deactivates it.
    sqlx::raw_sql("CREATE TRIGGER change_status BEFORE UPDATE ON reaxium_device FOR EACH ROW SET NEW.status_id=0").execute(&pool).await.unwrap();
    assert_eq!(configure(&pool, &parameters).await.unwrap()["status_id"], 0);
    sqlx::raw_sql("DROP TRIGGER change_status")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE reaxium_device SET configured=0,status_id=1 WHERE device_id=935; RENAME TABLE device_settings_by_business TO unavailable_device_settings;").execute(&pool).await.unwrap();
    let error_response = post_body(
        application(pool.clone()),
        "/ReaXiumDevice/downloadDeviceConfiguration",
        &json!({"ReaxiumParameters":{"ReaXiumDevice":parameters}}).to_string(),
    )
    .await;
    assert_eq!(error_response["ReaxiumResponse"]["code"], 3);
    assert_eq!(error_response["ReaxiumResponse"]["object"], json!([]));
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT configured FROM reaxium_device WHERE device_id=935")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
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
