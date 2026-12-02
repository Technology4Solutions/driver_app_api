//! Cloud's incremental, non-transactional device-route associations.
use crate::device_sync::{reply, validate_named_fields};
use crate::student_assignments::integer;
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn request(body: &Value) -> Result<(i64, Vec<i64>), &'static str> {
    // Cloud ignores the builder result; on failure its object is empty.
    let p = validate_named_fields(body, "Device", &["deviceId", "routeIds"])
        .map_err(|_| "Valid deviceId is required")?;
    let device = integer(&p["deviceId"]);
    if device <= 0 {
        return Err("Valid deviceId is required");
    }
    // PHP associative JSON objects also decode to arrays.
    let ids: Vec<i64> = match &p["routeIds"] {
        Value::Array(a) => a.iter().map(integer).collect(),
        Value::Object(o) => o.values().map(integer).collect(),
        _ => return Err("routeIds must be a non-empty array"),
    };
    if ids.is_empty() {
        return Err("routeIds must be a non-empty array");
    }
    Ok((device, ids))
}

pub async fn associate(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let (device, ids) = match request(&body) {
        Ok(p) => p,
        Err(message) => return Json(reply(json!(3), message, json!([]))),
    };
    match save(&pool, device, &ids).await {
        Ok(()) => Json(reply(
            json!(0),
            "SUCCESSFUL REQUEST",
            json!([{"message":"Routes associated to device successfully"}]),
        )),
        Err(error) => {
            tracing::error!(%error,"device route association failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}

async fn save(pool: &MySqlPool, device: i64, ids: &[i64]) -> Result<(), Error> {
    // No batch transaction, deduplication, deletion, or ownership/device check.
    for &route in ids {
        if route <= 0 {
            continue;
        }
        let times: Option<(Option<String>,Option<String>)> = sqlx::query_as("SELECT CAST(start_time AS CHAR),CAST(end_time AS CHAR) FROM routes WHERE id_route=? AND status_id=1 LIMIT 1")
            .bind(route).fetch_optional(pool).await?;
        let (start, end) = times.unwrap_or_default();
        let start = start.unwrap_or_else(|| "00:00:00".into());
        let end = end.unwrap_or_else(|| "00:00:00".into());
        let existing:Option<i64>=sqlx::query_scalar("SELECT CAST(id_device_routes AS SIGNED) FROM device_routes WHERE id_route=? AND device_id=? LIMIT 1")
            .bind(route).bind(device).fetch_optional(pool).await?;
        let now = chrono::Utc::now()
            .naive_utc()
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        if let Some(id) = existing {
            sqlx::query("UPDATE device_routes SET start_date=?,end_date=?,last_update=? WHERE id_device_routes=?")
                .bind(&start).bind(&end).bind(&now).bind(id).execute(pool).await?;
        } else {
            sqlx::query("INSERT INTO device_routes (id_route,device_id,start_date,end_date,last_update,session_uid) VALUES (?,?,?,?,?,0)")
                .bind(route).bind(device).bind(&start).bind(&end).bind(&now).execute(pool).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cloud_validation_and_casting() {
        assert_eq!(
            request(&json!({})).unwrap_err(),
            "Valid deviceId is required"
        );
        for value in [json!(0), json!(-1), json!(null)] {
            assert_eq!(
                request(&json!({"ReaxiumParameters":{"Device":{"deviceId":value,"routeIds":[1]}}}))
                    .unwrap_err(),
                "Valid deviceId is required"
            );
        }
        for value in [json!([]), json!({}), json!("1")] {
            assert_eq!(
                request(&json!({"ReaxiumParameters":{"Device":{"deviceId":935,"routeIds":value}}}))
                    .unwrap_err(),
                "routeIds must be a non-empty array"
            );
        }
        assert_eq!(request(&json!({"ReaxiumParameters":{"Device":{"deviceId":"935","routeIds":["10x",0,-1,10]}}})).unwrap(),(935,vec![10,0,-1,10]));
        assert_eq!(request(&json!({"ReaxiumParameters":{"Device":{"deviceId":935,"routeIds":["x UNION SELECT y"]}}})).unwrap_err(),"Valid deviceId is required");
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
            "/device/Device/associateRoutesToDevice",
            "/school_bus_cloud/device/Device/associateRoutesToDevice",
        ] {
            let app = Router::new()
                .route(path, post(associate))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 1,
                    session_id: "test".into(),
                }));
            let response = app
                .oneshot(
                    Request::post(path)
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from("bad JSON"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let body: Value =
                serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            assert_eq!(
                body,
                reply(json!(3), "Valid deviceId is required", json!([]))
            );
        }
    }
    #[tokio::test]
    #[ignore = "requires dedicated empty ROUTE_ASSOCIATIONS_TEST_DATABASE_URL"]
    async fn mysql_insert_update_defaults_retries_and_partial_failure() {
        let pool =
            MySqlPool::connect(&std::env::var("ROUTE_ASSOCIATIONS_TEST_DATABASE_URL").unwrap())
                .await
                .unwrap();
        sqlx::raw_sql("CREATE TABLE routes(id_route BIGINT PRIMARY KEY,status_id INT,start_time TIME,end_time TIME); INSERT INTO routes VALUES(10,1,'08:00:00','09:00:00'),(20,0,'10:00:00','11:00:00'); CREATE TABLE device_routes(id_device_routes BIGINT AUTO_INCREMENT PRIMARY KEY,id_route BIGINT,device_id BIGINT,start_date TIME,end_date TIME,last_update DATETIME,session_uid BIGINT); INSERT INTO device_routes(id_route,device_id,start_date,end_date,last_update,session_uid) VALUES(10,935,'00:00:00','00:00:00','2000-01-01',42),(99,935,'00:00:00','00:00:00','2000-01-01',0)").execute(&pool).await.unwrap();
        save(&pool, 935, &[10, 20, 30, 10, 0, -1]).await.unwrap();
        let rows:Vec<(i64,String,String,i64)>=sqlx::query_as("SELECT id_route,CAST(start_date AS CHAR),CAST(end_date AS CHAR),session_uid FROM device_routes WHERE device_id=935 ORDER BY id_route").fetch_all(&pool).await.unwrap();
        assert_eq!(
            rows,
            vec![
                (10, "08:00:00".into(), "09:00:00".into(), 42),
                (20, "00:00:00".into(), "00:00:00".into(), 0),
                (30, "00:00:00".into(), "00:00:00".into(), 0),
                (99, "00:00:00".into(), "00:00:00".into(), 0)
            ]
        );
        save(&pool, 935, &[10, 20, 30]).await.unwrap();
        save(&pool, 999, &[0, -1]).await.unwrap();
        sqlx::raw_sql("CREATE TRIGGER fail_route BEFORE INSERT ON device_routes FOR EACH ROW BEGIN IF NEW.id_route=50 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='test failure'; END IF; END").execute(&pool).await.unwrap();
        assert!(save(&pool, 999, &[40, 50, 60]).await.is_err());
        let ids: Vec<i64> =
            sqlx::query_scalar("SELECT id_route FROM device_routes WHERE device_id=999")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(ids, vec![40]);
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM device_routes WHERE device_id=935")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 4);
    }
}
