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
            (
                r#"{"ReaxiumParameters":{"UserAccess":{"access_type_id":3,"device_serial":"DEVICE"}}}"#,
                json!(3),
                "Missing parameter: card_code",
            ),
            (
                r#"{"ReaxiumParameters":{"UserAccess":{"access_type_id":4,"device_serial":"DEVICE"}}}"#,
                json!(3),
                "Missing parameter: document_id",
            ),
            (
                r#"{"ReaxiumParameters":{"UserAccess":{"access_type_id":99,"device_serial":"DEVICE"}}}"#,
                json!(3),
                "Invalid access type id 99",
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
            assert_eq!(res.status(), StatusCode::BAD_REQUEST);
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
    sqlx::query("UPDATE user_access_data SET invitation_code=? WHERE user_id=10")
        .bind("Invitation-café-£")
        .execute(&pool)
        .await
        .unwrap();
    let password = json!({"access_type_id":1,"device_serial":"DEVICE","username":"driver","password":"correct-password"});
    let user = access(&pool, &password).await.unwrap();
    assert_eq!(user["user_id"], 10);
    assert_eq!(user["credentials"]["invitation_code"], "Invitation-café-£");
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
            "Invalid Access, device not found",
        ),
        (
            json!({"access_type_id":3,"device_serial":"DEVICE","card_code":"ORPHAN-CARD"}),
            OFFSET,
        ),
        (
            json!({"access_type_id":2,"device_serial":"DEVICE"}),
            "Unsupported access type id 2",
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
        let error = access(&pool, &p).await.unwrap_err();
        assert_eq!(error.to_string(), message);
        let expected = if [2, 99].contains(&integer(&p["access_type_id"]))
            || p["access_type_id"] == json!(1.5)
        {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(access_response(Err(error)).0, expected);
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

#[test]
fn access_http_statuses_and_error_bodies() {
    for message in [
        "No user found by rfid code",
        "No user found by document id",
        "Insufficient Privileges",
        "Invalid Access, there is no business relation between the device and the user",
    ] {
        let (status, Json(body)) = access_response(Err(failure(StatusCode::FORBIDDEN, message)));
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body, reply(json!(3), message, json!([])));
    }
    let (status, Json(body)) = access_response(Err(sqlx::Error::PoolClosed.into()));
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, reply(json!(3), "Internal server error", json!([])));
    let user = json!({"user_id":10});
    let (status, Json(body)) = access_response(Ok(user.clone()));
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        reply(json!(0), "SUCCESSFUL REQUEST", json!([{"user":user}]))
    );
}

#[tokio::test]
async fn database_failure_returns_http_500_on_both_aliases() {
    use axum::{body::Body, http::Request, routing::post, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    pool.close().await;
    for path in [
        "/UserAccess/validateAccessInDevice",
        "/school_bus_cloud/UserAccess/validateAccessInDevice",
    ] {
        let app = Router::new()
            .route(path, post(validate))
            .layer(Extension(pool.clone()))
            .layer(Extension(crate::auth_sessions::Identity {
                user_id: 42,
                session_id: "test".into(),
            }));
        for params in [
            json!({"access_type_id":3,"device_serial":"DEVICE","card_code":"CARD"}),
            json!({"access_type_id":4,"device_serial":"DEVICE","document_id":"DOC"}),
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::post(path)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({"ReaxiumParameters":{"UserAccess":params}}).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let value: Value =
                serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            assert_eq!(value, reply(json!(3), "Internal server error", json!([])));
        }
    }
}
