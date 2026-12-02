//! Cloud Business/allBusinessWorkers: direct active worker businesses.
use crate::device_sync::{legacy_row, reply, scalar};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;
const INTERNAL: &str = "Internal Server Error, Please contact with the api administrator";

fn request(body: &Value) -> Result<&Value, Value> {
    // Cloud checks only isset(ReaxiumParameters), not the shared field validator.
    let Some(parameters) = body.get("ReaxiumParameters").filter(|v| !v.is_null()) else {
        return Err(reply(json!(1), "Invalid Json Object", json!([])));
    };
    parameters
        .get("Business")
        .and_then(|p| p.get("business_id"))
        .ok_or_else(|| reply(json!(3), INTERNAL, json!([])))
}
pub async fn all(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let business = match request(&body) {
        Ok(id) => id,
        Err(response) => return Json(response),
    };
    match workers(&pool, business).await {
        Ok(rows) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!(rows))),
        Err(error) => {
            tracing::error!(%error,"business worker lookup failed");
            Json(reply(json!(3), INTERNAL, json!([])))
        }
    }
}
async fn workers(pool: &MySqlPool, business: &Value) -> Result<Vec<Value>, Error> {
    // Equality to a bound NULL matches Cloud's legacy '= NULL' (no matches).
    // No DISTINCT/order/pagination, caller scope or parent status/type checks.
    sqlx::query("SELECT b.* FROM business b LEFT JOIN business_relationship br ON br.business_id_worker=b.business_id WHERE b.status_id=1 AND b.business_master_id=1 AND b.business_type_id=1 AND br.business_id_owner=?")
        .bind(if business.is_null(){None}else{Some(scalar(business))})
        .fetch_all(pool).await?.into_iter().map(legacy_row).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cloud_envelope_only_validation() {
        for body in [json!({}), json!({"ReaxiumParameters":null})] {
            assert_eq!(
                request(&body).unwrap_err(),
                reply(json!(1), "Invalid Json Object", json!([]))
            );
        }
        for body in [
            json!({"ReaxiumParameters":{}}),
            json!({"ReaxiumParameters":{"Business":{}}}),
        ] {
            assert_eq!(
                request(&body).unwrap_err(),
                reply(json!(3), INTERNAL, json!([]))
            );
        }
        for id in [json!(null), json!(0), json!(""), json!("x UNION SELECT y")] {
            let body = json!({"ReaxiumParameters":{"Business":{"business_id":id}}});
            assert_eq!(request(&body).unwrap(), &id);
        }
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
            "/Business/allBusinessWorkers",
            "/school_bus_cloud/Business/allBusinessWorkers",
        ] {
            let app = Router::new()
                .route(path, post(all))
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
            assert_eq!(body, reply(json!(1), "Invalid Json Object", json!([])));
        }
    }
    #[tokio::test]
    #[ignore = "requires dedicated empty BUSINESS_WORKERS_TEST_DATABASE_URL"]
    async fn mysql_filters_duplicates_full_rows_and_empty_results() {
        let pool =
            MySqlPool::connect(&std::env::var("BUSINESS_WORKERS_TEST_DATABASE_URL").unwrap())
                .await
                .unwrap();
        sqlx::raw_sql("CREATE TABLE business(business_id BIGINT,status_id INT,business_master_id BIGINT,business_type_id INT,business_name TEXT,business_logo TEXT,last_update TIMESTAMP NULL); CREATE TABLE business_relationship(business_id_owner BIGINT,business_id_worker BIGINT); INSERT INTO business VALUES(10,1,1,1,'School',NULL,'2026-12-01 10:00:00'),(20,0,1,1,'Inactive',NULL,NULL),(30,1,2,1,'Other master',NULL,NULL),(40,1,1,2,'Owner',NULL,NULL),(50,1,1,1,'Other owner',NULL,NULL),(60,1,1,1,'Indirect',NULL,NULL); INSERT INTO business_relationship VALUES(500,10),(500,10),(500,20),(500,30),(500,40),(999,50),(10,60)").execute(&pool).await.unwrap();
        // The owner business need not itself exist.
        let rows = workers(&pool, &json!(500)).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], rows[1]);
        assert_eq!(rows[0]["business_id"], 10);
        assert_eq!(rows[0]["business_logo"], Value::Null);
        assert_eq!(rows[0]["last_update"], "2026-12-01T10:00:00+00:00");
        for id in [json!(12345), Value::Null] {
            assert!(workers(&pool, &id).await.unwrap().is_empty());
        }
        assert!(workers(&pool, &json!("x UNION SELECT y"))
            .await
            .unwrap()
            .is_empty());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM business_relationship")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 7);
    }
}
