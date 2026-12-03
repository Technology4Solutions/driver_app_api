use super::*;
#[tokio::test]
async fn stakeholder_http_envelope_on_both_aliases() {
    use axum::{body::Body, http::Request, routing::post, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    for path in [
        "/Users/createStakeholderUser",
        "/school_bus_cloud/Users/createStakeholderUser",
    ] {
        let app = Router::new()
            .route(path, post(create_stakeholder))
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
        assert_eq!(body, reply(json!(4), "Invalid Json Header", json!([])));
    }
}
#[tokio::test]
#[ignore = "requires dedicated empty STAKEHOLDER_CREATION_TEST_DATABASE_URL"]
async fn mysql_stakeholder_links_replacement_rollback_and_legacy_document_bug() {
    let pool =
        MySqlPool::connect(&std::env::var("STAKEHOLDER_CREATION_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql("ALTER TABLE stakeholders MODIFY stakeholder_id BIGINT AUTO_INCREMENT; ALTER TABLE business_sequences ADD stakeholder_id_sequence BIGINT DEFAULT 0; INSERT INTO users(user_id,user_type_id,business_id,document_id,first_name,first_last_name,birthdate,email,status_id) VALUES(123,2,468,'SID1','Child','Test','2015-01-01','',0)").execute(&pool).await.unwrap();
    let request = json!({"Users":{"user_type_id":3,"business_id":468,"first_name":"Jane","first_last_name":"Smith","birthdate":"1980-01-01","email":"parent@example.test"},"Relationship":[{"user_id":123,"contact_type":"1,2","contact_role":"1"}],"PhoneNumbers":[{"phone_name":"Mobile","phone_number":"5551234"}]});
    let response = run_mode(&pool, request.clone(), 42, "", true)
        .await
        .unwrap();
    assert_eq!(response["ReaxiumResponse"]["code"], 0);
    let user = &response["ReaxiumResponse"]["object"][0];
    let id = user["user_id"].clone();
    let profile = user["Relationship"][0]["stakeholder_id"].clone();
    assert_eq!(user["business_id"], 500);
    assert_eq!(user["document_id"], "parent_C01");
    assert_eq!(user["Relationship"][0]["user_id"], 123);
    assert_eq!(user["Relationship"][0]["stakeholder_type_id"], "1,2");
    assert_eq!(user["Relationship"][0]["stakeholder_rol_type_id"], "1");
    let tokens: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM security_tokens")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tokens, 0);
    let access: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_access_data WHERE user_id=? AND access_type_id=4",
    )
    .bind(integer(&id))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(access, 1);
    assert_eq!(
        run_mode(&pool, request.clone(), 42, "", true)
            .await
            .unwrap()["ReaxiumResponse"]["code"],
        99
    );
    let duplicate = run_mode(&pool, request.clone(), 42, "", true)
        .await
        .unwrap();
    assert_eq!(duplicate["ReaxiumResponse"]["object"], request);
    let mut edit = request.clone();
    edit["Users"]["user_id"] = id.clone();
    edit["Users"]["stakeholder_id"] = profile.clone();
    edit["Users"]["document_id"] = user["document_id"].clone();
    // Direct-ID mode performs no existence/student/business checks.
    edit["Relationship"] = json!([{"user_id":999,"contact_type":"2","contact_role":"3"}]);
    let replacement = run_mode(&pool, edit.clone(), 42, "", true).await.unwrap();
    let new_profile =
        replacement["ReaxiumResponse"]["object"][0]["Relationship"][0]["stakeholder_id"].clone();
    assert_ne!(profile, new_profile);
    let old: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users_relationship WHERE stakeholder_id=?")
            .bind(integer(&profile))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(old, 0);
    edit["Users"]["stakeholder_id"] = new_profile.clone();
    edit["Relationship"] = json!([]);
    assert_eq!(
        run_mode(&pool, edit, 42, "", true)
            .await
            .unwrap_err()
            .to_string(),
        "The Contact cannot be registered since the Student ID(s) do not exist in the database."
    );
    let kept: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM users_relationship WHERE stakeholder_id=? AND user_id=999",
    )
    .bind(integer(&new_profile))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, 1);
    let mut invalid = request.clone();
    invalid["Users"]["email"] = json!("");
    invalid["Relationship"] = json!([]);
    assert!(run_mode(&pool, invalid.clone(), 42, "", true)
        .await
        .is_err());
    let seq: i64 = sqlx::query_scalar(
        "SELECT stakeholder_id_sequence FROM business_sequences WHERE business_id=500",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(seq, 1);
    invalid["Relationship"] = json!([{"document_id":"SID1","contact_type":"1","contact_role":"1"}]);
    assert_eq!(
        run_mode(&pool, invalid.clone(), 42, "", true)
            .await
            .unwrap_err()
            .to_string(),
        "Trying to access array offset on value of type null"
    );
    // Non-guardian types are not rejected; bypassing the base guardian helper
    // reaches the second document-mode bug: lookup rows lack contact metadata.
    invalid["Users"]["user_type_id"] = json!(5);
    invalid["Users"]["document_id"] = json!("OTHER1");
    assert_eq!(
        run_mode(&pool, invalid.clone(), 42, "", true)
            .await
            .unwrap_err()
            .to_string(),
        "Undefined array key \"contact_type\""
    );
    invalid["Relationship"] =
        json!([{"document_id":"MISSING","contact_type":"1","contact_role":"1"}]);
    assert_eq!(
        run_mode(&pool, invalid, 42, "", true)
            .await
            .unwrap_err()
            .to_string(),
        "The Contact cannot be registered since the Student ID(s) do not exist in the database."
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
}
