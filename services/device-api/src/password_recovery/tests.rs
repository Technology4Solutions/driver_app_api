use super::*;
#[test]
fn validation_retains_string_one_and_empty_code() {
    assert_eq!(
        request(&json!({})).unwrap_err(),
        reply(json!("1"), "Invalid Json Header", json!([]))
    );
    assert_eq!(
        request(&json!({"ReaxiumParameters":{"RecoveryPassword":{}}})).unwrap_err(),
        reply(json!("1"), "Missing parameter: email", json!([]))
    );
    assert!(
        request(&json!({"ReaxiumParameters":{"RecoveryPassword":{"email":"not-an-email"}}}))
            .is_ok()
    );
    assert_eq!(informational("test")["ReaxiumResponse"]["code"], "");
}
#[tokio::test]
async fn raw_json_validation_on_both_aliases() {
    use axum::{body::Body, http::Request, routing::post, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    for path in [
        "/RecoveryPassword/sendEmailRecoverPass",
        "/school_bus_cloud/RecoveryPassword/sendEmailRecoverPass",
    ] {
        let app = Router::new()
            .route(path, post(send))
            .layer(Extension(pool.clone()))
            .layer(Extension(crate::auth_sessions::Identity {
                user_id: 42,
                session_id: "test".into(),
            }));
        let res = app
            .oneshot(
                Request::post(path)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from("bad JSON"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let body: Value =
            serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(body, reply(json!("1"), "Invalid Json Header", json!([])));
    }
}
#[tokio::test]
#[ignore = "requires dedicated empty PASSWORD_RECOVERY_TEST_DATABASE_URL"]
async fn mysql_account_rules_tokens_and_mock_email_failures() {
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::post,
        Router,
    };
    let pool = MySqlPool::connect(&std::env::var("PASSWORD_RECOVERY_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(10);
    let app = Router::new().route(
        "/api/email/send",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let tx = tx.clone();
            async move {
                tx.send((headers, body)).await.unwrap();
                StatusCode::SERVICE_UNAVAILABLE
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mail = MailConfig {
        url: format!("http://{addr}/"),
        username: "mock-user".into(),
        password: "mock-password".into(),
        client: "test-client".into(),
        password_generation: Some("https://example.test/reset".into()),
    };
    for (email, message) in [
        (
            "missing@example.test",
            "The email address does not exist or it is invalid",
        ),
        (
            "inactive@example.test",
            "The email address does not exist or it is invalid",
        ),
        ("student@example.test", "The user type is invalid"),
        (
            "nologin@example.test",
            "The email received does not have an active user and password.",
        ),
    ] {
        assert_eq!(
            recover(&pool, &json!({"email":email}), &mail)
                .await
                .unwrap(),
            informational(message)
        );
    }
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM security_tokens WHERE user_id=1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before, 0);
    // Access status=0 and an empty/nonexistent password do not prevent recovery.
    for _ in 0..2 {
        let result = recover(&pool, &json!({"email":"active@example.test"}), &mail)
            .await
            .unwrap();
        assert_eq!(
            result,
            reply(json!(0), "Successfully Sent Email", json!([]))
        );
        let (headers, body) = rx.recv().await.unwrap();
        assert_eq!(
            headers["authorization"],
            "Basic bW9jay11c2VyOm1vY2stcGFzc3dvcmQ="
        );
        assert_eq!(headers["client-name"], "test-client");
        assert_eq!(headers["application-name"], "SchoolBus Legacy");
        assert_eq!(headers["user-agent"], "ReaxiumAPI/1.0");
        let data = &body["ReaxiumParameters"]["EmailService"];
        assert_eq!(
            data["system_info"],
            json!({"aplication_id":7,"aplication_name":"Reaxium School Bus"})
        );
        assert_eq!(data["email_data"]["to"], "active@example.test");
        assert_eq!(data["email_data"]["params"]["userName"], "login-name");
        assert_eq!(data["email_data"]["params"]["userFullName"], "Jane Smith");
        assert_eq!(
            data["email_data"]["params"]["url"],
            "https://example.test/reset"
        );
        assert_eq!(data["email_data"]["template"], "recovery_password_email");
        assert_eq!(data["email_data"]["attachments"], false);
        let reset = data["email_data"]["params"]["token"].as_str().unwrap();
        assert_eq!(reset.len(), 10);
        assert!(reset.chars().all(|c| c.is_ascii_alphanumeric()));
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM security_tokens WHERE token=? AND user_id=1 AND status_id=1",
        )
        .bind(reset)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 1);
    }
    let status: i32 =
        sqlx::query_scalar("SELECT status_id FROM security_tokens WHERE token='OLD_TOKEN'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, 3);
    let active: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM security_tokens WHERE user_id=1 AND status_id=1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(active, 2);
    // Existing token today suppresses old-token cleanup on later recovery requests.
    sqlx::query("INSERT INTO security_tokens(user_id,token,status_id,create_date) VALUES(9,'LATE_OLD',1,'2000-01-01')").execute(&pool).await.unwrap();
    let unavailable = MailConfig {
        url: "http://127.0.0.1:1/".into(),
        ..mail.clone()
    };
    assert_eq!(
        recover(&pool, &json!({"email":"active@example.test"}), &unavailable)
            .await
            .unwrap()["ReaxiumResponse"]["code"],
        0
    );
    let status: i32 =
        sqlx::query_scalar("SELECT status_id FROM security_tokens WHERE token='LATE_OLD'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, 1);
    for email in [
        "guardian@example.test",
        "admin@example.test",
        "data@example.test",
    ] {
        assert_eq!(
            recover(&pool, &json!({"email":email}), &unavailable)
                .await
                .unwrap()["ReaxiumResponse"]["code"],
            0
        );
    }
    // Missing configuration is a failed transport, not a failed token save.
    assert_eq!(
        recover(
            &pool,
            &json!({"email":"active@example.test"}),
            &MailConfig::default()
        )
        .await
        .unwrap()["ReaxiumResponse"]["code"],
        0
    );
    server.abort();
}
