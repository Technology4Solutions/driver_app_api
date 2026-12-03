use super::*;
#[tokio::test]
async fn raw_json_validation_on_both_aliases() {
    use axum::{body::Body, http::Request, routing::post, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    for path in [
        "/Users/allUsersWithFilterForDevice",
        "/school_bus_cloud/Users/allUsersWithFilterForDevice",
    ] {
        for (body, code, message) in [
            ("bad JSON", json!(4), "Invalid Json Header"),
            (
                r#"{"ReaxiumParameters":{"Users":{}}}"#,
                json!("1"),
                "Missing parameter: filter",
            ),
            (
                r#"{"ReaxiumParameters":{"Users":{"filter":"UNION SELECT x"}}}"#,
                json!("1"),
                "SQL Injection Attack Detected in field filter",
            ),
        ] {
            let app = Router::new()
                .route(path, post(search))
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
#[test]
fn loose_comparison_matches_scope_switch() {
    for value in [json!(1), json!("1"), json!(true), json!("1.0")] {
        assert!(equals_one(&value));
    }
    for value in [json!(1.5), json!("1junk"), json!(null), json!([])] {
        assert!(!equals_one(&value));
    }
}
#[tokio::test]
#[ignore = "requires dedicated empty DEVICE_USER_SEARCH_TEST_DATABASE_URL"]
async fn mysql_search_scope_sorting_nulls_and_full_response() {
    let pool = MySqlPool::connect(&std::env::var("DEVICE_USER_SEARCH_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let ids = |rows: Vec<Value>| {
        rows.into_iter()
            .map(|r| r["user_id"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    let normal =
        json!({"filter":"sMiTh","business_id":500,"business_master_id":1,"use_type_in_session":4});
    let found = users(&pool, &normal).await.unwrap();
    assert_eq!(ids(found.clone()), vec![2, 1]);
    assert_eq!(found[0]["user_type"]["user_type_name"], "Student");
    assert_eq!(found[0]["business"]["status_id"], 0);
    assert_eq!(found[1]["birthdate"], "1980-01-01T00:00:00+00:00");
    let admin = users(
        &pool,
        &json!({"filter":"smith","business_id":500,"business_master_id":1,"use_type_in_session":1}),
    )
    .await
    .unwrap();
    assert_eq!(ids(admin), vec![2, 3, 1]);
    let all = users(
        &pool,
        &json!({"filter":"","business_id":1,"business_master_id":999,"limit":1}),
    )
    .await
    .unwrap();
    assert_eq!(all.len(), 8);
    assert_eq!(
        ids(users(
            &pool,
            &json!({"filter":"","business_id":500,"business_master_id":1})
        )
        .await
        .unwrap()),
        vec![8, 5, 2, 1]
    );
    assert_eq!(
        ids(users(
            &pool,
            &json!({"filter":"ID8","business_id":468,"business_master_id":1})
        )
        .await
        .unwrap()),
        vec![8]
    );
    assert_eq!(
        ids(users(
            &pool,
            &json!({"filter":"other master","business_id":468,"business_master_id":2})
        )
        .await
        .unwrap()),
        vec![7]
    );
    let mut p = normal.clone();
    p["filter"] = json!("Deep");
    assert_eq!(
        users(&pool, &p).await.unwrap_err().to_string(),
        "No Users found"
    );
    assert_eq!(
        users(&pool, &json!({"filter":"missing","business_id":1}))
            .await
            .unwrap()
            .len(),
        1
    ); // null first_name cannot match CONCAT; only named user 9 matches
    let missing = users(&pool, &json!({"filter":"ID9","business_id":1}))
        .await
        .unwrap();
    assert_eq!(missing[0]["business"], Value::Null);
    assert_eq!(missing[0]["user_type"], Value::Null);
    assert_eq!(
        users(&pool, &json!({"filter":"smith","business_id":500}))
            .await
            .unwrap_err()
            .to_string(),
        "No Users found"
    );
    assert!(users(&pool, &json!({"filter":"smith"})).await.is_err());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 9);
}
