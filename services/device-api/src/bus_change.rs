//! Cloud device/Bus/changeNumber, including force semantics and non-atomic reassignment.
use crate::device_sync::{reply, scalar, validate_named_fields};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;
const MISSING: &str = "Bus number does not exist. Please contact your supervisor";
const CONFLICT:&str="Bus number is not available as it is currently in use by another tablet. Please contact your supervisor.";
fn request(body: &Value) -> Result<&Value, Value> {
    validate_named_fields(body, "Bus", &["device_id", "bus_number"]).map_err(|error| {
        reply(
            json!(3),
            error["ReaxiumResponse"]["message"]
                .as_str()
                .unwrap_or("Invalid Json Header"),
            json!([]),
        )
    })
}
pub async fn change(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let p = match request(&body) {
        Ok(p) => p,
        Err(response) => return Json(response),
    };
    match change_bus(&pool, p).await {
        Ok(()) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([]))),
        Err(error) => {
            tracing::error!(%error,"bus number change failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}
async fn bus(pool: &MySqlPool, number: &str) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT CAST(bus_id AS SIGNED) FROM bus WHERE bus_number=? AND status_id=1 LIMIT 1",
    )
    .bind(number)
    .fetch_optional(pool)
    .await
}
async fn relationship(pool: &MySqlPool, id: i64) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT CAST(device_id AS CHAR) FROM bus_device_relationship WHERE bus_id=? LIMIT 1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}
fn loose_device_equal(found: &str, device: &Value) -> bool {
    if let Value::Bool(b) = device {
        return (found != "" && found != "0") == *b;
    }
    let requested = scalar(device);
    match (found.trim().parse::<f64>(), requested.trim().parse::<f64>()) {
        (Ok(a), Ok(b)) => a == b,
        _ => found == requested,
    }
}
async fn change_bus(pool: &MySqlPool, p: &Value) -> Result<(), Error> {
    let number = scalar(&p["bus_number"]);
    let device = scalar(&p["device_id"]);
    let force = p["force"] == Value::Bool(true);
    if let Some(id) = bus(pool, &number).await? {
        if let Some(current) = relationship(pool, id).await? {
            // Cloud casts both IDs to string here and compares strictly.
            if current != device && !force {
                return Err(CONFLICT.into());
            }
        }
    }
    let now = chrono::Utc::now().with_timezone(&chrono_tz::America::New_York);
    let start = (now - chrono::Duration::minutes(180))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let end = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let recent:Option<String>=sqlx::query_scalar("SELECT CAST(dt.device_id AS CHAR) FROM device_traffic dt INNER JOIN reaxium_device rd ON dt.device_id=rd.device_id WHERE dt.bus_info=? AND dt.traffic_date BETWEEN ? AND ? ORDER BY dt.traffic_date DESC LIMIT 1")
        .bind(&number).bind(&start).bind(&end).fetch_optional(pool).await?;
    if recent
        .as_ref()
        .is_some_and(|id| !loose_device_equal(id, &p["device_id"]))
        && !force
    {
        return Err(CONFLICT.into());
    }
    if let Some(user) = p.get("user_id").filter(|v| !v.is_null()) {
        let allowed:Option<i32>=sqlx::query_scalar("SELECT 1 FROM bus b INNER JOIN business_bus bb ON bb.bus_id=b.bus_id INNER JOIN users u ON u.business_id=bb.business_id WHERE b.bus_number=? AND u.user_id=? LIMIT 1")
            .bind(&number).bind(scalar(user)).fetch_optional(pool).await?;
        if allowed.is_none() {
            return Err(MISSING.into());
        }
    }
    // Cloud repeats the active-bus and relationship lookups after validation.
    let id = bus(pool, &number).await?.ok_or(MISSING)?;
    if let Some(current) = relationship(pool, id).await? {
        if loose_device_equal(&current, &p["device_id"]) {
            return Ok(());
        }
    }
    // No enclosing transaction: earlier deletions remain if the insert throws.
    // Cloud conditionally deletes only when it found an existing relationship.
    if relationship(pool, id).await?.is_some() {
        sqlx::query("DELETE FROM bus_device_relationship WHERE bus_id=?")
            .bind(id)
            .execute(pool)
            .await?;
    }
    let exists: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM bus_device_relationship WHERE device_id=? LIMIT 1")
            .bind(&device)
            .fetch_optional(pool)
            .await?;
    if exists.is_some() {
        sqlx::query("DELETE FROM bus_device_relationship WHERE device_id=?")
            .bind(&device)
            .execute(pool)
            .await?;
    }
    let assigned = chrono::Utc::now()
        .with_timezone(&chrono_tz::America::New_York)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    sqlx::query("INSERT INTO bus_device_relationship(bus_id,device_id,status_id,assign_date) VALUES(?,?,1,?)")
        .bind(id).bind(&device).bind(assigned).execute(pool).await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validation_and_device_comparison() {
        assert_eq!(
            request(&json!({})).unwrap_err(),
            reply(json!(3), "Invalid Json Header", json!([]))
        );
        assert_eq!(
            request(&json!({"ReaxiumParameters":{"Bus":{"device_id":935}}})).unwrap_err(),
            reply(json!(3), "Missing parameter: bus_number", json!([]))
        );
        assert_eq!(request(&json!({"ReaxiumParameters":{"Bus":{"device_id":935,"bus_number":"x UNION SELECT y"}}})).unwrap_err()["ReaxiumResponse"]["message"],"SQL Injection Attack Detected in field bus_number");
        assert!(loose_device_equal("935", &json!("0935")));
        assert!(!loose_device_equal("935", &json!("other")));
    }
    #[tokio::test]
    async fn raw_json_http_validation() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/device/Bus/changeNumber",
            "/school_bus_cloud/device/Bus/changeNumber",
        ] {
            let app = Router::new()
                .route(path, post(change))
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
            assert_eq!(body, reply(json!(3), "Invalid Json Header", json!([])));
        }
    }
    #[tokio::test]
    #[ignore = "requires dedicated empty BUS_CHANGE_TEST_DATABASE_URL"]
    async fn mysql_conflicts_force_scope_reassignment_and_partial_failure() {
        let pool = MySqlPool::connect(&std::env::var("BUS_CHANGE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("bus_change_fixture.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let mut p = json!({"device_id":935,"bus_number":"A","old_bus_number":"B"});
        assert_eq!(
            change_bus(&pool, &p).await.unwrap_err().to_string(),
            CONFLICT
        );
        for value in [json!("true"), json!(1)] {
            p["force"] = value;
            assert_eq!(
                change_bus(&pool, &p).await.unwrap_err().to_string(),
                CONFLICT
            );
        }
        p["force"] = json!(true);
        p["user_id"] = json!(999);
        assert_eq!(
            change_bus(&pool, &p).await.unwrap_err().to_string(),
            MISSING
        );
        p["user_id"] = json!(123);
        change_bus(&pool, &p).await.unwrap();
        let rows: Vec<(i64, i64, i32)> = sqlx::query_as(
            "SELECT bus_id,device_id,status_id FROM bus_device_relationship ORDER BY bus_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows, vec![(1, 935, 1)]);
        let before: i64 =
            sqlx::query_scalar("SELECT id FROM bus_device_relationship WHERE bus_id=1")
                .fetch_one(&pool)
                .await
                .unwrap();
        change_bus(&pool, &p).await.unwrap();
        let after: i64 =
            sqlx::query_scalar("SELECT id FROM bus_device_relationship WHERE bus_id=1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(before, after);
        // Latest traffic blocks even when no current relationship exists.
        let now = chrono::Utc::now().with_timezone(&chrono_tz::America::New_York);
        sqlx::query(
            "INSERT INTO device_traffic(device_id,bus_info,traffic_date) VALUES(936,'C',?)",
        )
        .bind((now - chrono::Duration::minutes(5)).naive_local())
        .execute(&pool)
        .await
        .unwrap();
        p["bus_number"] = json!("C");
        p["force"] = json!(false);
        p.as_object_mut().unwrap().remove("user_id");
        assert_eq!(
            change_bus(&pool, &p).await.unwrap_err().to_string(),
            CONFLICT
        );
        sqlx::query(
            "INSERT INTO device_traffic(device_id,bus_info,traffic_date) VALUES(935,'C',?)",
        )
        .bind((now - chrono::Duration::minutes(1)).naive_local())
        .execute(&pool)
        .await
        .unwrap();
        change_bus(&pool, &p).await.unwrap();
        // Old traffic and traffic with a nonexistent device do not block.
        sqlx::query("INSERT INTO device_traffic(device_id,bus_info,traffic_date) VALUES(936,'B',?),(999,'B',?)").bind((now-chrono::Duration::minutes(181)).naive_local()).bind(now.naive_local()).execute(&pool).await.unwrap();
        p["bus_number"] = json!("B");
        change_bus(&pool, &p).await.unwrap();
        p["bus_number"] = json!("INACTIVE");
        assert_eq!(
            change_bus(&pool, &p).await.unwrap_err().to_string(),
            MISSING
        );
        p["bus_number"] = json!("MISSING");
        assert_eq!(
            change_bus(&pool, &p).await.unwrap_err().to_string(),
            MISSING
        );
        sqlx::raw_sql("CREATE TRIGGER fail_assignment BEFORE INSERT ON bus_device_relationship FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='insert failed'").execute(&pool).await.unwrap();
        p["bus_number"] = json!("A");
        p["force"] = json!(true);
        assert!(change_bus(&pool, &p).await.is_err());
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM bus_device_relationship WHERE device_id=935")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 0);
    }
}
