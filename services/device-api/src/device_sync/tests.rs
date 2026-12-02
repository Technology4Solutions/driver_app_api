use super::*;
use sqlx::mysql::MySqlPoolOptions;

// Dedicated disposable schema only. Never point this at a production database.
#[tokio::test]
#[ignore = "requires a dedicated disposable DEVICE_SYNC_TEST_DATABASE_URL schema"]
async fn cloud_download_filters_payload_and_nontransactional_side_effects() {
    let url = std::env::var("DEVICE_SYNC_TEST_DATABASE_URL").expect("dedicated sync test schema");
    let pool = MySqlPoolOptions::new()
        .max_connections(1)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query("SET SESSION sql_mode='ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'")
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("fixture.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let request = json!({"device_id":935,"device_token":"new-push"});
    let full = repository::synchronize(&pool, &request).await.unwrap();
    assert_eq!(full["deviceBusinessOwner"]["business_id"], 468);
    assert_eq!(full["busNumberRelation"], "17");
    assert_eq!(full["deviceAccessData"].as_array().unwrap().len(), 2);
    let alice = full["deviceAccessData"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["Users"]["user_id"] == 1)
        .unwrap();
    assert_eq!(alice["user_password"], "fixture-password");
    assert_eq!(
        full["deviceRoutesInfo"]["routes"].as_array().unwrap().len(),
        1
    );
    let route = &full["deviceRoutesInfo"]["routes"][0];
    assert_eq!(
        route["routes_group_association"].as_array().unwrap().len(),
        1
    );
    // Multiple route assignments, credentials and groups must still yield one
    // user row, with strict grouping enabled on the connection.
    assert_eq!(route["users"].as_array().unwrap().len(), 1);
    assert_eq!(route["users"][0]["user_id"], 1);
    assert_eq!(route["users"][0]["first_name"], "Alice");
    assert_eq!(route["users"][0]["user_photo"], Value::Null);
    assert_eq!(route["stops"][0]["users"].as_array().unwrap().len(), 1);
    assert_eq!(full["activities"][0]["users"], json!([{"user_id":1}]));
    assert_eq!(full["places"][0]["place_name"], "Place");
    assert_eq!(full["dictionaries"][0]["dictionary"][0]["label"], "Label");
    assert_eq!(full["seatingChart"][0]["assignedTo"]["user_id"], 1);
    assert_eq!(full["seatingChart"][0]["busNumber"], 17);
    assert_eq!(full["seatingChart"][0]["lastUpdate"], "2026-01-01 12:00:00");
    sqlx::raw_sql("UPDATE device_status SET last_sync='2000-01-01'; RENAME TABLE seating_charts TO temporarily_unavailable_seating;").execute(&pool).await.unwrap();
    assert!(repository::synchronize(&pool, &request).await.is_err());
    assert_ne!(
        sqlx::query_scalar::<_, String>(
            "SELECT CAST(last_sync AS CHAR) FROM device_status WHERE device_id=935"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        "2000-01-01 00:00:00"
    );
    sqlx::query("RENAME TABLE temporarily_unavailable_seating TO seating_charts")
        .execute(&pool)
        .await
        .unwrap();
    let partial = repository::synchronize(
        &pool,
        &json!({"device_id":935,"device_token":"partial-push","last_sync":"2026-01-01 00:00:00"}),
    )
    .await
    .unwrap();
    assert_eq!(partial["deviceAccessData"].as_array().unwrap().len(), 1); // user timestamp, inclusive boundary
    assert_eq!(partial["deviceRoutesInfo"], full["deviceRoutesInfo"]);
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT device_token FROM reaxium_device WHERE device_id=935"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        "partial-push"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT CAST(last_sync AS CHAR) FROM device_status WHERE device_id=935"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        partial["sync_date"].as_str().unwrap()
    );
    sqlx::query(
        "UPDATE user_access_data SET last_update='2026-02-01' WHERE user_access_data_id=12",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        repository::synchronize(
            &pool,
            &json!({"device_id":935,"device_token":"push","last_sync":"2026-02-01"})
        )
        .await
        .unwrap()["deviceAccessData"]
            .as_array()
            .unwrap()
            .len(),
        1
    ); // credential timestamp
    for (id, message) in [
        (937, "Device no found"),
        (999, "Device no found"),
        (936, "Device id not configured in a device"),
        (
            938,
            "The device id: 938 do not have any business related with it",
        ),
    ] {
        assert_eq!(
            repository::synchronize(&pool, &json!({"device_id":id,"device_token":"push"}))
                .await
                .unwrap_err()
                .to_string(),
            message
        );
    }
    sqlx::raw_sql("DROP TABLE activities; DROP TABLE places; DELETE FROM seating_charts; DELETE FROM device_routes;").execute(&pool).await.unwrap();
    let empty = repository::synchronize(&pool, &request).await.unwrap();
    assert_eq!(empty["activities"], json!([]));
    assert_eq!(empty["places"], json!([]));
    assert!(empty["deviceRoutesInfo"].is_null());
    assert!(empty["seatingChart"].is_null());
    sqlx::raw_sql("DELETE FROM device_status;")
        .execute(&pool)
        .await
        .unwrap();
    repository::synchronize(&pool, &request).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM device_status WHERE device_id=935")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    // A mandatory read failure must leave the earlier push-token write committed.
    sqlx::query("DROP TABLE user_access_data")
        .execute(&pool)
        .await
        .unwrap();
    assert!(repository::synchronize(
        &pool,
        &json!({"device_id":935,"device_token":"committed-before-failure"})
    )
    .await
    .is_err());
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT device_token FROM reaxium_device WHERE device_id=935"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        "committed-before-failure"
    );
    pool.close().await;
}
