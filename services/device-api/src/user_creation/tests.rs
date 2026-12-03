use super::*;
#[tokio::test]
async fn malformed_envelopes_on_both_aliases() {
    use axum::{body::Body, http::Request, routing::post, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    for path in ["/Users/createUser", "/school_bus_cloud/Users/createUser"] {
        let app = Router::new()
            .route(path, post(create))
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
        let v: Value =
            serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(v, reply(json!(4), "Invalid Json Header", json!([])));
    }
}
#[tokio::test]
#[ignore = "requires dedicated empty USER_CREATION_TEST_DATABASE_URL"]
async fn mysql_user_graph_validation_sequences_contacts_and_rollback() {
    let pool = MySqlPool::connect(&std::env::var("USER_CREATION_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let student = json!({"Users":{"user_type_id":2,"business_id":468,"first_name":"Student","first_last_name":"One","birthdate":"2015-01-01","email":"duplicate@example.test"},"Routes":[{"id_route":10,"start_time":"2026-12-01 08:00:00","end_time":"2026-12-01 09:00:00"}],"Stops":[{"id_route":10,"id_stop":20,"start_time":"2026-12-01 08:00:00","end_time":"2026-12-01 09:00:00","in_out":1}],"Students":[{"grade_id":{"department_id":7},"eligibility":1,"special_ed":0,"district_id_enr":"A","district_id_ins":"B","mileage":5,"days_in_term":180}],"Relationship":[{"stakeholder_id":900,"contact_type":"1,2","contact_role":"1"}],"PhoneNumbers":[{"phone_name":"Mobile","phone_number":"5551234"}],"Address":[{"address":{"address":"Main Street"},"latitude":1,"longitude":2}]});
    let response = run(&pool, student.clone(), 42, "localhost").await.unwrap();
    assert_eq!(response["ReaxiumResponse"]["code"], 0);
    let user = &response["ReaxiumResponse"]["object"][0];
    let id = user["user_id"].clone();
    assert_eq!(user["document_id"], "ES01");
    assert_eq!(user["session_uid"], 42);
    assert_eq!(user["PhoneNumbers"], Value::Null);
    assert_eq!(user["Address"], Value::Null);
    for table in [
        "students",
        "route_users",
        "stops_users",
        "department_users",
        "phone_numbers_relationship",
        "address_relationship",
        "users_relationship",
        "user_access_data",
    ] {
        let count: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table} WHERE user_id=?"))
                .bind(integer(&id))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 1, "{table}");
    }
    let duplicate = json!({"Users":{"user_type_id":5,"business_id":468,"email":"duplicate@example.test","birthdate":null}});
    assert_eq!(
        run(&pool, duplicate, 42, "localhost").await.unwrap()["ReaxiumResponse"]["code"],
        99
    );
    let driver = json!({"Users":{"user_type_id":4,"business_id":468,"first_name":"Driver","first_last_name":"Test","birthdate":"1980-01-01","email":"driver@example.test"},"Buses":[{"bus_id":3,"assign_date":"2026-12-01 00:00:00","end_date":null,"relation_type":19}],"RouteGroups":[{"id_route_group":4,"assign_date":"2026-12-01 00:00:00"}],"Driver":[{"driver_type":{"status_id":22}}]});
    let d = run(&pool, driver.clone(), 42, "localhost").await.unwrap();
    let d = &d["ReaxiumResponse"]["object"][0];
    assert_eq!(d["business_id"], 500);
    assert_eq!(d["document_id"], "driver_C01");
    assert_eq!(d["buses"].as_array().unwrap().len(), 1);
    let tokens: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM security_tokens WHERE user_id=?")
        .bind(integer(&d["user_id"]))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tokens, 1);
    let mut bad = driver;
    bad["Users"]["business_id"] = json!(600);
    assert_eq!(
        run(&pool, bad, 42, "localhost")
            .await
            .unwrap_err()
            .to_string(),
        "Selected school has no county"
    );
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut missing = student.clone();
    missing.as_object_mut().unwrap().remove("Stops");
    assert_eq!(
        run(&pool, missing, 42, "localhost")
            .await
            .unwrap_err()
            .to_string(),
        "Please define a StudentID"
    );
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before, after);
    let seq: i64 = sqlx::query_scalar(
        "SELECT student_id_sequence FROM business_sequences WHERE business_id=468",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(seq, 1);
    let mut collision = student;
    collision["Users"]["document_id"] = json!("ES01");
    assert_eq!(
        run(&pool, collision, 42, "localhost")
            .await
            .unwrap_err()
            .to_string(),
        "The ID can't be repeated. The ID already exist"
    );
    let minimal = json!({"Users":{"user_type_id":2,"business_id":468,"document_id":"EMPTY-STUDENT","birthdate":null},"Students":[],"Routes":[],"Stops":[],"Driver":[],"PhoneNumbers":[],"Address":[]});
    let minimal = run(&pool, minimal, 42, "localhost").await.unwrap();
    assert_eq!(
        minimal["ReaxiumResponse"]["object"][0]["Students"],
        json!([])
    );
    let edit = json!({"Users":{"user_id":id,"user_type_id":2,"business_id":468,"document_id":"ES01","birthdate":"2015-01-01","email":"duplicate@example.test"},"Routes":[],"Stops":[],"PhoneNumbers":[],"Address":[]});
    let edit = run(&pool, edit, 42, "localhost").await.unwrap();
    assert_eq!(edit["ReaxiumResponse"]["object"][0]["Address"], json!([]));
    for table in [
        "route_users",
        "stops_users",
        "users_relationship",
        "phone_numbers_relationship",
        "address_relationship",
    ] {
        let count: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table} WHERE user_id=?"))
                .bind(integer(&id))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    // Type-8 remote failure happens AFTER local persistence.
    let util = json!({"Users":{"user_type_id":8,"business_id":468,"document_id":"DATA1","first_name":"Data","first_last_name":"Admin","birthdate":null,"email":"","url_prospect":"invalid/"}});
    assert_eq!(
        run(&pool, util, 42, "localhost")
            .await
            .unwrap_err()
            .to_string(),
        "Invalid central Reaxium URL"
    );
    let persisted: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE document_id='DATA1'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(persisted, 1);
}
