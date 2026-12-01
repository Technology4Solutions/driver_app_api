use super::*;
use sqlx::mysql::MySqlPoolOptions;
fn disabled() -> VisionConfig {
    VisionConfig {
        enabled: false,
        destination: None,
        timezone: chrono_tz::America::New_York,
    }
}
fn millis() -> i64 {
    chrono::DateTime::parse_from_rfc3339("2026-11-28T16:00:00Z")
        .unwrap()
        .timestamp_millis()
}
fn passenger(trace: &str) -> Value {
    json!({"userId":1,"deviceId":938,"accessType":"IN","accessDate":millis()+999,"userAccessType":"RFID","traceId":trace,"route_id":7,"stop_id":9,"stop_id_by_distance":10})
}
fn anonymous(id: i64) -> Value {
    json!({"anonymousAccessID":id,"deviceId":938,"routeId":7,"stopId":9,"rfidNumber":"UNKNOWN","trafficType":1,"traceId":"anonymous","busInfo":"17","accessDate":millis()})
}
fn event(job: i64, trace: &str, kind: i64) -> Value {
    json!({"jobRecordId":job,"traceId":trace,"userId":1,"routeId":7,"stopId":9,"trafficTypeId":kind,"busInfo":"17","deviceTrafficDate":millis(),"deviceId":999})
}
fn statuses(result: &Value) -> Value {
    result["ReaxiumResponse"]["object"].clone()
}
async fn count(pool: &MySqlPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}
#[test]
fn dates_and_enum_contract_preserve_cloud_inputs() {
    assert_eq!(
        date(&json!(millis() + 999)).unwrap().to_string(),
        "2026-11-28 11:00:00"
    );
    assert_eq!(
        date(&json!(millis().to_string())).unwrap(),
        date(&json!(millis())).unwrap()
    );
    for (input, expected) in [
        ("2026-03-08T07:00:00Z", "2026-03-08 03:00:00"),
        ("2026-11-01T05:30:00Z", "2026-11-01 01:30:00"),
    ] {
        let timestamp = chrono::DateTime::parse_from_rfc3339(input)
            .unwrap()
            .timestamp_millis();
        assert_eq!(date(&json!(timestamp)).unwrap().to_string(), expected);
    }
    assert!(date(&json!({})).is_err());
    assert!(date(&json!("not-a-date")).is_err());
    assert!(date(&json!("")).is_err());
    assert!(items(&json!("bad")).is_err());
    assert!(validate_fields(&json!({"ReaxiumParameters":{"ReaxiumDevice":{}}}), &[]).is_ok());
}
#[tokio::test]
async fn upload_http_preserves_missing_device_error_instead_of_new_required_field_validation() {
    use axum::{body::Body, http::Request, routing::post, Router};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let pool = MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    let app = Router::new()
        .route("/upload", post(synchronize_access))
        .layer(Extension(pool))
        .layer(Extension(Arc::new(disabled())))
        .layer(Extension(crate::auth_sessions::Identity {
            user_id: 1,
            session_id: "test".into(),
        }));
    for (body, code, message) in [
        ("bad", 4, "Invalid Json Header"),
        (
            r#"{"ReaxiumParameters":{"ReaxiumDevice":{}}}"#,
            3,
            "Undefined index: device_id",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::post("/upload")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let result: Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(result["ReaxiumResponse"]["code"], code);
        assert_eq!(result["ReaxiumResponse"]["message"], message);
    }
}
#[tokio::test]
#[ignore = "requires a dedicated disposable DEVICE_SYNC_UPLOAD_TEST_DATABASE_URL schema"]
async fn replay_preserves_transactions_duplicates_partial_success_and_vision_side_effects() {
    let url = std::env::var("DEVICE_SYNC_UPLOAD_TEST_DATABASE_URL")
        .expect("dedicated upload test schema");
    let pool=MySqlPoolOptions::new().max_connections(1).after_connect(|connection,_|Box::pin(async move {
        sqlx::query("SET SESSION sql_mode='ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'").execute(connection).await?;Ok(())
    })).connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("upload_fixture.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let vision = disabled();
    let request = json!({"device_id":935,"accessBulkObject":[passenger("passenger")],"anonymousAccessBulkObject":[anonymous(50)],"deviceTrafficBulkObject":[event(100,"route-first",3)]});
    let result = run(&pool, &vision, &request).await.unwrap();
    assert_eq!(result["ReaxiumResponse"]["code"], 0);
    assert_eq!(
        statuses(&result),
        json!([{"bulk_name":"users_access","bulk_status":"successful"},{"bulk_name":"anonymous_access","bulk_status":"successful"},{"bulk_name":"device_traffic","bulk_status":"successful"}])
    );
    let row=sqlx::query("SELECT device_id,traffic_type_id,access_id,CAST(datetime AS CHAR) AS datetime,bus_info,stop_number,stop_name,assigned_bus FROM traffic").fetch_one(&pool).await.unwrap();
    assert_eq!(row.get::<i64, _>("device_id"), 938);
    assert_eq!(row.get::<i32, _>("traffic_type_id"), 1);
    assert_eq!(row.get::<i64, _>("access_id"), 100); // inactive credential remains eligible, as Cloud
    assert_eq!(row.get::<String, _>("datetime"), "2026-11-28 11:00:00");
    assert_eq!(row.get::<String, _>("bus_info"), "Not Assigned");
    assert_eq!(row.get::<String, _>("stop_number"), "STOP10");
    assert_eq!(row.get::<String, _>("stop_name"), "Distance stop");
    assert_eq!(row.get::<String, _>("assigned_bus"), "schema-default");
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT assigned_bus FROM anonymous_student_access LIMIT 1"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        "17"
    );
    assert_eq!(
        count(&pool, "SELECT device_id FROM device_traffic LIMIT 1").await,
        935
    ); // top-level device
    run(&pool, &vision, &request).await.unwrap();
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM traffic").await, 1);
    assert_eq!(
        count(&pool, "SELECT COUNT(*) FROM anonymous_student_access").await,
        2
    ); // no explicit anonymous dedup
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM device_traffic").await, 1);
    // Existing job ID bypasses the other fields, and is not scoped by device.
    assert_eq!(
        statuses(
            &run(
                &pool,
                &vision,
                &json!({"device_id":938,"deviceTrafficBulkObject":[{"jobRecordId":100}]})
            )
            .await
            .unwrap()
        )[0]["bulk_status"],
        "successful"
    );
    assert_eq!(statuses(&run(&pool,&vision,&json!({"device_id":935,"deviceTrafficBulkObject":[{"jobRecordId":101,"traceId":"route-first","trafficTypeId":3}]})).await.unwrap())[0]["bulk_status"],"successful");
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM device_traffic").await, 1);
    let missing_credential = json!({"device_id":935,"accessBulkObject":[{"userId":999,"deviceId":935,"accessType":"IN","accessDate":millis(),"userAccessType":"RFID","traceId":"missing"}]});
    assert_eq!(
        statuses(&run(&pool, &vision, &missing_credential).await.unwrap())[0]["bulk_status"],
        "successful"
    );
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM traffic").await, 1);
    let mut lowercase = passenger("lowercase");
    lowercase["userAccessType"] = json!("rfid");
    run(
        &pool,
        &vision,
        &json!({"device_id":935,"accessBulkObject":[lowercase]}),
    )
    .await
    .unwrap();
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM traffic WHERE trace_id='lowercase'"
        )
        .await,
        0
    );
    let null_offsets = run(
        &pool,
        &vision,
        &json!({"device_id":935,"accessBulkObject":[null,42,true]}),
    )
    .await
    .unwrap();
    assert_eq!(statuses(&null_offsets)[0]["bulk_status"], "successful");
    // Recognized access-type mapping, including case sensitivity.
    let mut biometric = passenger("biometric");
    biometric["userId"] = json!(2);
    biometric["userAccessType"] = json!("BIOMETRIC");
    biometric["accessType"] = json!("OUT");
    let mut document = passenger("document");
    document["userId"] = json!(3);
    document["userAccessType"] = json!("DocumentID");
    run(
        &pool,
        &vision,
        &json!({"device_id":935,"accessBulkObject":[biometric,document]}),
    )
    .await
    .unwrap();
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM traffic WHERE access_id=101 AND traffic_type_id=2"
        )
        .await,
        1
    );
    assert_eq!(
        count(&pool, "SELECT COUNT(*) FROM traffic WHERE access_id=102").await,
        1
    );
    let partial = json!({"device_id":935,"accessBulkObject":[passenger("must-rollback"),{}],"anonymousAccessBulkObject":[{},anonymous(99)],"deviceTrafficBulkObject":[event(400,"after-other-failure",6)]});
    let result = run(&pool, &vision, &partial).await.unwrap();
    assert_eq!(result["ReaxiumResponse"]["code"], 0);
    assert_eq!(statuses(&result)[0]["bulk_status"], "fail");
    assert_eq!(statuses(&result)[1]["bulk_status"], "successful");
    assert_eq!(statuses(&result)[2]["bulk_status"], "successful");
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM traffic WHERE trace_id='must-rollback'"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM anonymous_student_access WHERE anonymous_job_access_id=99"
        )
        .await,
        1
    );
    let result=run(&pool,&vision,&json!({"device_id":935,"accessBulkObject":[passenger("must-commit")],"deviceTrafficBulkObject":[event(401,"must-rollback",6),{}]})).await.unwrap();
    assert_eq!(statuses(&result)[0]["bulk_status"], "successful");
    assert_eq!(statuses(&result)[1]["bulk_status"], "fail");
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM traffic WHERE trace_id='must-commit'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM device_traffic WHERE job_record_id=401"
        )
        .await,
        0
    );
    // Preserve the old stop_id/id_stop discrepancy; positive stop IDs are not falsely deduplicated.
    run(&pool,&vision,&json!({"device_id":935,"deviceTrafficBulkObject":[event(200,"stops",15),event(201,"stops",15),event(300,"alarms",6),event(301,"alarms",6)]})).await.unwrap();
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM device_traffic WHERE trace_id='stops'"
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM device_traffic WHERE trace_id='alarms'"
        )
        .await,
        2
    );
    let mut zero = event(202, "zero-stop", 5);
    zero["stopId"] = json!(0);
    let mut zero_again = zero.clone();
    zero_again["jobRecordId"] = json!(203);
    run(
        &pool,
        &vision,
        &json!({"device_id":935,"deviceTrafficBulkObject":[zero,zero_again]}),
    )
    .await
    .unwrap();
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM device_traffic WHERE trace_id='zero-stop'"
        )
        .await,
        1
    );
    for (id, message) in [
        (936, "Device id not configured in a device"),
        (937, "Device no found"),
        (939, "Device id not configured in a device"),
        (999, "Device no found"),
    ] {
        assert_eq!(
            run(&pool, &vision, &json!({"device_id":id}))
                .await
                .unwrap_err()
                .to_string(),
            message
        );
    }
    assert_eq!(
        statuses(
            &run(&pool, &vision, &json!({"device_id":935}))
                .await
                .unwrap()
        ),
        json!([])
    );
    assert_eq!(
        statuses(
            &run(
                &pool,
                &vision,
                &json!({"device_id":935,"accessBulkObject":null})
            )
            .await
            .unwrap()
        ),
        json!([])
    );
    let result=run(&pool,&vision,&json!({"device_id":935,"accessBulkObject":[],"anonymousAccessBulkObject":{},"deviceTrafficBulkObject":[]})).await.unwrap();
    assert_eq!(statuses(&result).as_array().unwrap().len(), 3);
    for key in [
        "accessBulkObject",
        "anonymousAccessBulkObject",
        "deviceTrafficBulkObject",
    ] {
        let mut request = json!({"device_id":935});
        request[key] = json!("bad");
        assert_eq!(
            statuses(&run(&pool, &vision, &request).await.unwrap())[0]["bulk_status"],
            "fail"
        );
    }
    // Vision dispatch happens before commit and cannot be undone by a later batch failure.
    let receiver = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let vision = VisionConfig {
        enabled: true,
        destination: Some(receiver.local_addr().unwrap()),
        timezone: chrono_tz::America::New_York,
    };
    let result=tokio::time::timeout(std::time::Duration::from_secs(3),run(&pool,&vision,&json!({"device_id":935,"deviceTrafficBulkObject":[event(500,"vision-before-rollback",4),{}]}))).await.unwrap().unwrap();
    assert_eq!(statuses(&result)[0]["bulk_status"], "fail");
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM device_traffic WHERE job_record_id=500"
        )
        .await,
        0
    );
    let mut packet = [0u8; 256];
    let (size, _) = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        receiver.recv_from(&mut packet),
    )
    .await
    .unwrap()
    .unwrap();
    let serial_length = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    assert_eq!(&packet[8..8 + serial_length], b"123456789012345");
    let avl = 8 + serial_length;
    assert_eq!(
        u64::from_be_bytes(packet[avl + 2..avl + 10].try_into().unwrap()),
        millis() as u64
    );
    assert_eq!(
        u16::from_be_bytes(packet[avl + 26..avl + 28].try_into().unwrap()),
        402
    );
    assert_eq!(
        u32::from_be_bytes(packet[size - 9..size - 5].try_into().unwrap()),
        7
    );
    sqlx::query("RENAME TABLE bus_device_relationship TO unavailable_bus_relation")
        .execute(&pool)
        .await
        .unwrap();
    let result = run(
        &pool,
        &vision,
        &json!({"device_id":935,"deviceTrafficBulkObject":[event(501,"vision-failure",3)]}),
    )
    .await
    .unwrap();
    assert_eq!(statuses(&result)[0]["bulk_status"], "successful");
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM device_traffic WHERE job_record_id=501"
        )
        .await,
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
        count(
            &pool,
            "SELECT id_route FROM device_activity WHERE device_id=935"
        )
        .await,
        77
    );
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM alerts").await, 0);
    pool.close().await;
}
