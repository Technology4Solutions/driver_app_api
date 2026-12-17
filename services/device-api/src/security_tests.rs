//! Disposable MySQL/Redis integration checks for session authentication.
use super::*;
use axum::{
    body::Body,
    http::{Request, StatusCode},
    Extension, Json,
};
use http_body_util::BodyExt;
use redis::AsyncCommands;
use serde_json::{json, Value};
use sqlx::MySqlPool;
use std::sync::Arc;
use tower::ServiceExt;

fn config() -> device_status::Config {
    device_status::Config {
        jwt_secret: "test-signing-key-with-at-least-32-bytes".into(),
        dispatcher_username: String::new(),
        dispatcher_password: String::new(),
        broadcast_enabled: false,
        broadcast_endpoint: String::new(),
        broadcast_timeout: std::time::Duration::from_secs(1),
    }
}
async fn post(app: Router, path: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut request = Request::post(path).header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    if response.status() == StatusCode::UNAUTHORIZED {
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
    }
    let status = response.status();
    (
        status,
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap(),
    )
}
#[tokio::test]
async fn all_protected_aliases_return_real_401_without_reading_body_or_database() {
    let config = config();
    let now = jsonwebtoken::get_current_timestamp();
    let expired=jsonwebtoken::encode(&jsonwebtoken::Header::default(),&json!({"iss":"driver_app_api","aud":"driver_app_api","sub":"42","sid":"test","iat":now-900,"exp":now-120}),&jsonwebtoken::EncodingKey::from_secret(config.jwt_secret.as_bytes())).unwrap();
    let legacy = jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &json!({"iss":"driver_app_api","aud":"driver_app_api","sub":"42","iat":now,"exp":now+900}),
        &jsonwebtoken::EncodingKey::from_secret(config.jwt_secret.as_bytes()),
    )
    .unwrap();
    let app = router(telemetry::Metrics::new().unwrap()).layer(Extension(Arc::new(config)));
    for path in [
        "/api/DeviceStatus/updateStatus",
        "/device/DeviceStatus/update",
        "/api/DeviceAccess/bulkUserAccess",
        "/device/DeviceAccess/bulkUserAccess",
        "/api/Device/saveTrafficAttendance",
        "/api/Device/saveDeviceTrafficAttendance",
        "/api/auth/logout",
        "/api/auth/logout-all",
        "/DeviceTraffic/beginARoute",
        "/DeviceTraffic/endARoute",
        "/DeviceTraffic/interruptARoute",
        "/DeviceTraffic/sendTraffic",
        "/DeviceTraffic/beginAMergeRoute",
        "/DeviceTraffic/endAMergedRoute",
        "/DeviceTraffic/interruptAMergedRoute",
        "/UserAccess/executeAnAccessOfAUserInABus",
        "/Synchro/synchronizeDeviceAccess",
        "/Synchro/synchronizeAccess",
        "/ReaXiumDevice/downloadDeviceConfiguration",
        "/device/Device/config",
        "/Users/createUser",
        "/Users/allUsersWithFilterForDevice",
        "/UserAccess/validateAccessInDevice",
        "/RecoveryPassword/sendEmailRecoverPass",
        "/Users/createStakeholderUser",
        "/StudentNoticeFlag/syncForDevice",
        "/device/Bus/changeNumber",
        "/Business/allBusinessWorkers",
        "/device/Users/getStudentGuardianContact",
        "/Routes/getRouteInformationById",
        "/device/Device/associateRoutesToDevice",
        "/device/Device/downloadLimitedRoutes",
        "/device/Users/getStudentRouteStopAssignments",
        "/device/DeviceStatus/reportOffLineDeviceLocations",
        "/Alarm/sendNotification",
        "/Alarm/sendNextStopNotification",
        "/Alarm/sendSkippedStopNotification",
        "/Alarm/sendManualSkippedStopNotification",
    ] {
        for path in [path.to_string(), format!("/school_bus_cloud{path}")]
            .into_iter()
            .filter(|p| {
                !p.starts_with("/school_bus_cloud/api/")
                    && (!p.starts_with("/school_bus_cloud/device/")
                        || p == "/school_bus_cloud/device/Device/config"
                        || p == "/school_bus_cloud/device/Bus/changeNumber"
                        || p == "/school_bus_cloud/device/Users/getStudentGuardianContact"
                        || p == "/school_bus_cloud/device/Device/associateRoutesToDevice"
                        || p == "/school_bus_cloud/device/Device/downloadLimitedRoutes"
                        || p == "/school_bus_cloud/device/Users/getStudentRouteStopAssignments"
                        || p
                            == "/school_bus_cloud/device/DeviceStatus/reportOffLineDeviceLocations")
            })
        {
            for token in [
                None,
                Some("invalid"),
                Some(expired.as_str()),
                Some(legacy.as_str()),
            ] {
                let (status, _) = post(app.clone(), &path, token, json!({})).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
            }
        }
    }
}
#[tokio::test]
#[ignore = "requires disposable SECURITY_DATABASE_URL ending in /device_api_security_test and SECURITY_REDIS_URL"]
async fn redis_sessions_rotation_replay_and_revocation_without_schema_changes() {
    let url = std::env::var("SECURITY_DATABASE_URL").unwrap();
    assert!(url.ends_with("/device_api_security_test"));
    let redis_url = std::env::var("SECURITY_REDIS_URL").unwrap();
    std::env::set_var("REDIS_URL", &redis_url);
    let mut conn = redis::Client::open(redis_url.clone())
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .unwrap();
    let pool = MySqlPool::connect(&url).await.unwrap();
    for statement in [
        "DROP TABLE IF EXISTS user_access_data,users,device_business,reaxium_device,business_relationship",
        "CREATE TABLE business_relationship (business_id_owner BIGINT,business_id_worker BIGINT)",
        "INSERT INTO business_relationship VALUES (7,70),(8,80)",
        "CREATE TABLE device_business (device_id BIGINT,business_id BIGINT)",
        "CREATE TABLE reaxium_device (device_id BIGINT PRIMARY KEY,device_serial VARCHAR(100))",
        "INSERT INTO device_business VALUES (935,7),(936,8),(937,7),(938,7),(938,8)",
        "INSERT INTO reaxium_device VALUES (935,'SERIAL-935'),(936,'SERIAL-936'),(937,'SERIAL-937')",
        "CREATE TABLE users (user_id BIGINT PRIMARY KEY,business_id BIGINT,status_id INT)",
        "CREATE TABLE user_access_data (user_access_data_id BIGINT PRIMARY KEY,user_id BIGINT,user_login_name VARCHAR(255),user_hash_password VARCHAR(255),access_type_id INT,status_id INT)",
        "INSERT INTO users VALUES (42,7,1)",
    ] { sqlx::query(statement).execute(&pool).await.unwrap(); }
    let hash = bcrypt::hash("password", 4).unwrap();
    sqlx::query("INSERT INTO user_access_data VALUES (1,42,'driver',?,1,1)")
        .bind(&hash)
        .execute(&pool)
        .await
        .unwrap();
    let config = Arc::new(config());
    let sink = || async { Json(json!({"ok":true})) };
    let app = Router::new()
        .route("/DeviceTraffic/beginARoute", axum::routing::post(sink))
        .route("/Users/allUsersWithFilterForDevice", axum::routing::post(sink))
        .route("/school_bus_cloud/Users/allUsersWithFilterForDevice", axum::routing::post(sink))
        .route("/Users/createUser", axum::routing::post(sink))

        .route("/employee_attendance/EmployeeAttendance/save", axum::routing::post(sink))
        .route("/Synchro/synchronizeAccess", axum::routing::post(sink))
        .route("/api/DeviceStatus/updateStatus", axum::routing::post(sink))
        .route(
            "/api/DeviceAccess/bulkUserAccess",
            axum::routing::post(sink),
        )
        .route(
            "/api/auth/logout",
            axum::routing::post(auth_sessions::logout),
        )
        .route(
            "/api/auth/logout-all",
            axum::routing::post(auth_sessions::logout_all),
        )
        .route_layer(middleware::from_fn(access_control::guard))
        .route("/api/auth/token", axum::routing::post(auth::token))
        .route("/api/auth/revoke", axum::routing::post(auth_sessions::revoke))
        .route(
            "/api/auth/refresh",
            axum::routing::post(auth_sessions::refresh),
        )
        .layer(Extension(config.clone()))
        .layer(Extension(pool.clone()));
    let login = json!({"username":"driver","password":"password"});
    let (status, session) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let access = session["access_token"].as_str().unwrap();
    let refresh = session["refresh_token"].as_str().unwrap();
    assert_eq!(refresh.len(), 96);
    let sid = &refresh[..32];
    let event = json!({"ReaxiumParameters":{"DeviceTraffic":{"device_id":935,"driver_id":42,"business_id":7}}});
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(access),
            event.clone()
        )
        .await
        .0,
        StatusCode::OK
    );
    // A transport operator can associate students from its linked schools.
    for path in ["/Users/allUsersWithFilterForDevice", "/school_bus_cloud/Users/allUsersWithFilterForDevice", "/Users/createUser"] {
        for (business,expected) in [(7,StatusCode::OK),(70,StatusCode::OK),(80,StatusCode::FORBIDDEN),(8,StatusCode::FORBIDDEN)] {
            let body=json!({"ReaxiumParameters":{"Users":{"business_id":business,"filter":"Student"}}});
            assert_eq!(post(app.clone(),path,Some(access),body).await.0,expected);
        }
        let body=json!({"ReaxiumParameters":{"Users":{"business_id":70,"device_id":936}}});
        assert_eq!(post(app.clone(),path,Some(access),body).await.0,StatusCode::FORBIDDEN);
    }
    let body=json!({"ReaxiumParameters":{"DeviceTraffic":{"device_id":935,"business_id":70}}});
    assert_eq!(post(app.clone(),"/DeviceTraffic/beginARoute",Some(access),body).await.0,StatusCode::FORBIDDEN);
    // Only business boundaries are enforced, not driver/device assignments.
    for (device, business, expected) in [(936,8,StatusCode::FORBIDDEN),(936,7,StatusCode::FORBIDDEN),
        (937,7,StatusCode::OK),(938,7,StatusCode::OK),(935,8,StatusCode::FORBIDDEN),(999,7,StatusCode::FORBIDDEN)] {
        let event = json!({"ReaxiumParameters":{"DeviceTraffic":{"device_id":device,"driver_id":43,"business_id":business}}});
        assert_eq!(post(app.clone(),"/DeviceTraffic/beginARoute",Some(access),event).await.0,expected);
    }
    let batch = json!({"ReaxiumParameters":{"BulkUserAccess":[{"device_id":935},{"device_id":936}]}});
    assert_eq!(post(app.clone(),"/api/DeviceAccess/bulkUserAccess",Some(access),batch).await.0,StatusCode::FORBIDDEN);
    for (serial, expected) in [("SERIAL-935",StatusCode::OK),("SERIAL-936",StatusCode::FORBIDDEN)] {
        let event = json!({"ReaxiumParameters":{"DeviceStatus":{"device_imei":serial}}});
        assert_eq!(post(app.clone(),"/api/DeviceStatus/updateStatus",Some(access),event).await.0,expected);
    }
    // Synchronous legacy paths must not bypass authorization; inspect inner
    // offline records even when the batch's outer device belongs to this business.
    for path in ["/employee_attendance/EmployeeAttendance/save", "/Synchro/synchronizeAccess"] {
        let namespace = if path.contains("EmployeeAttendance") { "EmployeeAttendance" } else { "ReaxiumDevice" };
        for (device, expected) in [(937,StatusCode::OK),(936,StatusCode::FORBIDDEN)] {
            let body = if namespace == "EmployeeAttendance" {
                json!({"ReaxiumParameters":{namespace:[{"device_id":device,"user_id":999}]}})
            } else {
                json!({"ReaxiumParameters":{namespace:{"device_id":935,"accessBulkObject":[{"deviceId":device}]}}})
            };
            assert_eq!(post(app.clone(),path,Some(access),body).await.0,expected);
        }
    }
    let stored: std::collections::HashMap<String, String> =
        conn.hgetall(auth_sessions::session_key(sid)).await.unwrap();
    assert_eq!(stored["refresh_hash"], auth_sessions::hash(refresh));
    let issued: u64 = stored["issued_at"].parse().unwrap();
    let expires: u64 = stored["expires_at"].parse().unwrap();
    assert_eq!(session["refresh_expires_in"].as_u64(), Some(expires - issued));
    let issue_date = chrono::DateTime::from_timestamp(issued as i64, 0).unwrap().date_naive();
    assert_eq!(expires as i64, issue_date.succ_opt().unwrap().and_hms_opt(4,0,0).unwrap().and_utc().timestamp());
    assert!(!stored.values().any(|v| v == refresh || v == &hash));
    let identity = auth_sessions::Identity {
        user_id: 42,
        session_id: sid.into(),
    };
    let mut queued = event.clone();
    std::env::set_var("REAXIUM_API_JWT_SECRET", &config.jwt_secret);
    access_control::stamp(&mut queued, &identity, "DeviceTraffic", &config.jwt_secret).unwrap();
    assert!(access_control::queued(&pool, &queued, &["DeviceTraffic"])
        .await
        .is_ok());
    let mut foreign_queued = json!({"ReaxiumParameters":{"DeviceTraffic":{"device_id":936,"business_id":7}}});
    access_control::stamp(&mut foreign_queued, &identity, "DeviceTraffic", &config.jwt_secret).unwrap();
    assert!(access_control::queued(&pool, &foreign_queued, &["DeviceTraffic"]).await.is_err());
    let mut tampered = queued.clone();
    tampered["ReaxiumParameters"]["DeviceTraffic"]["device_id"] = json!(936);
    assert!(access_control::queued(&pool, &tampered, &["DeviceTraffic"])
        .await
        .is_err());
    // Knowing the public session locator is insufficient to revoke a session with a forged secret.
    let forged = format!("{sid}{}", "0".repeat(64));
    assert_eq!(
        post(
            app.clone(),
            "/api/auth/refresh",
            None,
            json!({"refresh_token":forged})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(access),
            event.clone()
        )
        .await
        .0,
        StatusCode::OK
    );
    let (status, next) = post(
        app.clone(),
        "/api/auth/refresh",
        None,
        json!({"refresh_token":refresh}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(session["refresh_token"], next["refresh_token"]);
    let rotated: std::collections::HashMap<String,String> = conn.hgetall(auth_sessions::session_key(sid)).await.unwrap();
    assert_eq!(rotated["issued_at"], stored["issued_at"], "rotation keeps login issue time");
    assert_eq!(rotated["expires_at"], stored["expires_at"], "rotation never extends the cutoff");
    assert!(next["refresh_expires_in"].as_u64().unwrap() <= session["refresh_expires_in"].as_u64().unwrap());
    assert_eq!(
        post(
            app.clone(),
            "/api/auth/refresh",
            None,
            json!({"refresh_token":refresh})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(next["access_token"].as_str().unwrap()),
            event.clone()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(
            app.clone(),
            "/api/auth/refresh",
            None,
            json!({"refresh_token":next["refresh_token"]})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert!(access_control::queued(&pool, &queued, &["DeviceTraffic"])
        .await
        .is_err());
    let (_, parallel) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    let request = json!({"refresh_token":parallel["refresh_token"]});
    let (left, right) = tokio::join!(
        post(app.clone(), "/api/auth/refresh", None, request.clone()),
        post(app.clone(), "/api/auth/refresh", None, request)
    );
    assert!(
        (left.0 == StatusCode::OK && right.0 == StatusCode::UNAUTHORIZED)
            || (right.0 == StatusCode::OK && left.0 == StatusCode::UNAUTHORIZED)
    );
    let winner = if left.0 == StatusCode::OK {
        left.1
    } else {
        right.1
    };
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(winner["access_token"].as_str().unwrap()),
            event.clone()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (_, one) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    let (_, two) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    assert_eq!(
        post(
            app.clone(),
            "/api/auth/logout-all",
            Some(one["access_token"].as_str().unwrap()),
            json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(two["access_token"].as_str().unwrap()),
            event.clone()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(
            app.clone(),
            "/api/auth/refresh",
            None,
            json!({"refresh_token":two["refresh_token"]})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (_, single) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    assert_eq!(
        post(
            app.clone(),
            "/api/auth/logout",
            Some(single["access_token"].as_str().unwrap()),
            json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        post(
            app.clone(),
            "/api/auth/refresh",
            None,
            json!({"refresh_token":single["refresh_token"]})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (_, password_session) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    sqlx::query("UPDATE user_access_data SET user_hash_password='changed'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(password_session["access_token"].as_str().unwrap()),
            event.clone()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    sqlx::query("UPDATE user_access_data SET user_hash_password=?")
        .bind(&hash)
        .execute(&pool)
        .await
        .unwrap();
    let (_, inactive) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    sqlx::query("UPDATE users SET status_id=2")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(inactive["access_token"].as_str().unwrap()),
            event.clone()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    sqlx::query("UPDATE users SET status_id=1")
        .execute(&pool)
        .await
        .unwrap();
    let (_, evicted) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    let evicted_sid = &evicted["refresh_token"].as_str().unwrap()[..32];
    let _: usize = conn
        .del(auth_sessions::session_key(evicted_sid))
        .await
        .unwrap();
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(evicted["access_token"].as_str().unwrap()),
            event.clone()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    // Even a retained Redis hash/TTL must not admit old, future, or pre-migration sessions.
    for offset in [-2i64, 1, 0] {
        let (_, expired) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
        let refresh = expired["refresh_token"].as_str().unwrap();
        let key = auth_sessions::session_key(&refresh[..32]);
        if offset == 0 {
            let _:usize = conn.hdel(&key,"issued_at").await.unwrap();
        } else {
            let issued = chrono::Utc::now() + chrono::Duration::days(offset);
            let expiry = issued.date_naive().succ_opt().unwrap().and_hms_opt(4,0,0).unwrap().and_utc().timestamp();
            let _:() = conn.hset_multiple(&key,&[("issued_at",issued.timestamp().to_string()),("expires_at",expiry.to_string())]).await.unwrap();
        }
        assert_eq!(post(app.clone(),"/api/auth/refresh",None,json!({"refresh_token":refresh})).await.0,StatusCode::UNAUTHORIZED);
        assert_eq!(post(app.clone(),"/DeviceTraffic/beginARoute",Some(expired["access_token"].as_str().unwrap()),event.clone()).await.0,StatusCode::UNAUTHORIZED);
    }
    let (_, revocable) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    let original = revocable["refresh_token"].as_str().unwrap();
    let forged = format!("{}{}", &original[..32], "0".repeat(64));
    assert_eq!(post(app.clone(),"/api/auth/revoke",None,json!({"refresh_token":forged})).await.0,StatusCode::OK);
    assert_eq!(post(app.clone(),"/DeviceTraffic/beginARoute",Some(revocable["access_token"].as_str().unwrap()),event.clone()).await.0,StatusCode::OK);
    let (_, rotated) = post(app.clone(),"/api/auth/refresh",None,json!({"refresh_token":original})).await;
    for _ in 0..2 {
        assert_eq!(post(app.clone(),"/api/auth/revoke",None,json!({"refresh_token":original})).await.0,StatusCode::OK);
    }
    assert_eq!(post(app.clone(),"/DeviceTraffic/beginARoute",Some(rotated["access_token"].as_str().unwrap()),event.clone()).await.0,StatusCode::UNAUTHORIZED);
    assert_eq!(post(app.clone(),"/api/auth/refresh",None,json!({"refresh_token":rotated["refresh_token"]})).await.0,StatusCode::UNAUTHORIZED);
    assert_eq!(post(app.clone(),"/api/auth/revoke",None,json!({"refresh_token":"bad"})).await.0,StatusCode::BAD_REQUEST);
    let (_, cached) = post(app.clone(), "/api/auth/token", None, login.clone()).await;
    std::env::set_var("REDIS_URL", "redis://127.0.0.1:1/");
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(cached["access_token"].as_str().unwrap()),
            event.clone()
        )
        .await
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        post(app.clone(), "/api/auth/token", None, login.clone())
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    std::env::set_var("REDIS_URL", &redis_url);
    assert_eq!(
        post(
            app.clone(),
            "/DeviceTraffic/beginARoute",
            Some(cached["access_token"].as_str().unwrap()),
            event
        )
        .await
        .0,
        StatusCode::OK
    );
}
