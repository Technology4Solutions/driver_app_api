use super::*;
#[tokio::test]
async fn validation_on_both_aliases() {
    use axum::{body::Body, http::Request, routing::post, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    for path in [
        "/UserAccess/validateAccessInDevice",
        "/school_bus_cloud/UserAccess/validateAccessInDevice",
    ] {
        for (body, code, message) in [
            ("bad JSON", json!(4), "Invalid Json Header"),
            (
                r#"{"ReaxiumParameters":{"UserAccess":{}}}"#,
                json!("1"),
                "Missing parameter: access_type_id",
            ),
            (
                r#"{"ReaxiumParameters":{"UserAccess":{"access_type_id":1,"device_serial":"DEVICE"}}}"#,
                json!(3),
                "Missing parameter: username",
            ),
        ] {
            let app = Router::new()
                .route(path, post(validate))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 42,
                    session_id: "test".into(),
                }));
            let res = app
                .oneshot(
                    Request::post(path)
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            let value: Value =
                serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            assert_eq!(value, reply(code, message, json!([])));
        }
    }
}
#[tokio::test]
#[ignore = "requires dedicated empty DEVICE_LOGIN_TEST_DATABASE_URL"]
async fn mysql_password_rfid_document_roles_scope_and_nested_response() {
    let pool = MySqlPool::connect(&std::env::var("DEVICE_LOGIN_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let hash = bcrypt::hash("correct-password", 4).unwrap();
    sqlx::query("INSERT INTO user_access_data(user_id,access_type_id,status_id,user_login_name,user_hash_password,rfid_code,document_id) VALUES(10,99,0,'driver',?,'CARD','DOC'),(11,1,1,'admin',?,'ADMIN-CARD','ADMIN-DOC'),(12,3,1,NULL,NULL,'STUDENT-CARD',NULL),(999,3,1,NULL,NULL,'ORPHAN-CARD',NULL)").bind(&hash).bind(&hash).execute(&pool).await.unwrap();
    let password = json!({"access_type_id":1,"device_serial":"DEVICE","username":"driver","password":"correct-password"});
    let user = access(&pool, &password).await.unwrap();
    assert_eq!(user["user_id"], 10);
    assert_eq!(user["status_id"], 2);
    assert_eq!(user["user_type"]["user_type_id"], 4);
    assert_eq!(user["business"]["business_name"], "County");
    assert_eq!(user["credentials"]["access_type_id"], 99);
    assert_eq!(user["credentials"]["status_id"], 0);
    assert_eq!(user["phone_numbers"][0]["phone_number"], "5551234");
    assert_eq!(user["phone_numbers"][0]["_joinData"]["user_id"], 10);
    assert_eq!(user["address"][0]["address"], "Main Street");
    assert_eq!(user["stakeholders"][0]["0"]["user_id"], 20);
    assert_eq!(user["stakeholders"][0]["stakeholder_type_name"], "Parent");
    assert_eq!(user["stakeholders"][0]["android_id"], "android");
    let rfid = access(
        &pool,
        &json!({"access_type_id":3,"device_serial":"DEVICE","card_code":"CARD"}),
    )
    .await
    .unwrap();
    assert_eq!(user, rfid);
    let doc = access(
        &pool,
        &json!({"access_type_id":4,"device_serial":"DEVICE","document_id":"DOC"}),
    )
    .await
    .unwrap();
    assert_eq!(doc["user_id"], 10);
    for key in ["stakeholders", "phone_numbers", "address"] {
        assert!(doc.get(key).is_none());
    }
    for role in [1, 4, 5, 7, 8, 9, 10, 13] {
        sqlx::query("UPDATE users SET user_type_id=? WHERE user_id=11")
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        assert!(access(
            &pool,
            &json!({"access_type_id":3,"device_serial":"DEVICE","card_code":"ADMIN-CARD"})
        )
        .await
        .is_ok());
    }
    for (p, message) in [
        (
            json!({"access_type_id":1,"device_serial":"DEVICE","username":"driver","password":"wrong"}),
            "The password that you've entered is incorrect.",
        ),
        (
            json!({"access_type_id":1,"device_serial":"DEVICE","username":"missing","password":"wrong"}),
            "No user found by user and password",
        ),
        (
            json!({"access_type_id":3,"device_serial":"DEVICE","card_code":"MISSING"}),
            "No user found by rfid code",
        ),
        (
            json!({"access_type_id":4,"device_serial":"DEVICE","document_id":"MISSING"}),
            "No user found by document id",
        ),
        (
            json!({"access_type_id":3,"device_serial":"DEVICE","card_code":"STUDENT-CARD"}),
            "Insufficient Privileges",
        ),
        (
            json!({"access_type_id":3,"device_serial":"EMPTY","card_code":"CARD"}),
            "Invalid Access, the device dont have any business configuration",
        ),
        (
            json!({"access_type_id":3,"device_serial":"OTHER","card_code":"CARD"}),
            "Invalid Access, there is no business relation between the device and the user",
        ),
        (
            json!({"access_type_id":3,"device_serial":"MISSING","card_code":"CARD"}),
            OFFSET,
        ),
        (
            json!({"access_type_id":3,"device_serial":"DEVICE","card_code":"ORPHAN-CARD"}),
            OFFSET,
        ),
        (
            json!({"access_type_id":2,"device_serial":"DEVICE"}),
            "Undefined variable $userByCredentials",
        ),
        (
            json!({"access_type_id":99,"device_serial":"DEVICE"}),
            "Invalid access type id 99",
        ),
        (
            json!({"access_type_id":1.5,"device_serial":"DEVICE"}),
            "Invalid access type id 1.5",
        ),
    ] {
        assert_eq!(access(&pool, &p).await.unwrap_err().to_string(), message);
    }
    // Document access rejects non-drivers even when another role is allowed by RFID.
    assert_eq!(
        access(
            &pool,
            &json!({"access_type_id":4,"device_serial":"DEVICE","document_id":"ADMIN-DOC"})
        )
        .await
        .unwrap_err()
        .to_string(),
        OFFSET
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_access_data")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 4);
}
