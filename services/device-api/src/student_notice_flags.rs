//! Cloud's read-only student notice flag full/incremental synchronization.
use crate::device_sync::{legacy_row, reply, scalar, validate_named_fields};
use crate::student_assignments::integer;
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;
fn request(body: &Value) -> Result<&Value, Value> {
    validate_named_fields(body, "StudentNoticeFlag", &["business_id"]).map_err(|error| {
        reply(
            json!(3),
            error["ReaxiumResponse"]["message"]
                .as_str()
                .unwrap_or("Invalid Json Header"),
            json!([]),
        )
    })
}
pub async fn sync(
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
    match flags(&pool, p).await {
        Ok(dto) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([dto]))),
        Err(error) => {
            tracing::error!(%error,"student notice flag sync failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}
async fn flags(pool: &MySqlPool, p: &Value) -> Result<Value, Error> {
    // Cloud uses raw fetchAll(), whose temporal columns are SQL strings, not
    // Cake entities' ISO date serialization. CAST keeps that distinction.
    let mut sql=String::from("SELECT f.id,f.user_id,f.business_id,f.label,CAST(f.start_date AS CHAR) AS start_date,CAST(f.end_date AS CHAR) AS end_date,f.active,CAST(f.updated_at AS CHAR) AS updated_at FROM student_notice_flag f WHERE f.business_id=?");
    let since = p.get("since").filter(|v| !v.is_null());
    if since.is_some() {
        sql.push_str(" AND f.updated_at > ?");
    } else {
        sql.push_str(" AND f.active=1 AND CURRENT_DATE BETWEEN f.start_date AND f.end_date");
    }
    sql.push_str(" ORDER BY f.updated_at ASC,f.id ASC");
    let mut query = sqlx::query(&sql).bind(integer(&p["business_id"]));
    if let Some(since) = since {
        query = query.bind(scalar(since));
    }
    let rows = query
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(legacy_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(
        json!({"flags":rows,"server_time":chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validation_matches_cloud_and_leaves_since_unvalidated() {
        assert_eq!(
            request(&json!({})).unwrap_err(),
            reply(json!(3), "Invalid Json Header", json!([]))
        );
        assert_eq!(
            request(&json!({"ReaxiumParameters":{"StudentNoticeFlag":{}}})).unwrap_err(),
            reply(json!(3), "Missing parameter: business_id", json!([]))
        );
        assert_eq!(
            request(&json!({"ReaxiumParameters":{"StudentNoticeFlag":{"business_id":null}}}))
                .unwrap_err(),
            reply(json!(3), "Missing parameter: business_id", json!([]))
        );
        assert!(request(&json!({"ReaxiumParameters":{"StudentNoticeFlag":{"business_id":0,"since":"not a date"}}})).is_ok());
        assert_eq!(request(&json!({"ReaxiumParameters":{"StudentNoticeFlag":{"business_id":"x UNION SELECT y"}}})).unwrap_err()["ReaxiumResponse"]["message"],"SQL Injection Attack Detected in field business_id");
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
            "/StudentNoticeFlag/syncForDevice",
            "/school_bus_cloud/StudentNoticeFlag/syncForDevice",
        ] {
            let app = Router::new()
                .route(path, post(sync))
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
    #[ignore = "requires dedicated empty NOTICE_FLAGS_TEST_DATABASE_URL"]
    async fn mysql_full_incremental_boundaries_order_and_sql_dates() {
        let pool = MySqlPool::connect(&std::env::var("NOTICE_FLAGS_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("student_notice_flags_fixture.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let p = json!({"business_id":468});
        let full = flags(&pool, &p).await.unwrap();
        let ids = |v: &Value| {
            v["flags"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["id"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&full), vec![1, 2, 6]);
        assert_eq!(full["flags"][0]["updated_at"], "2026-01-01 10:00:00");
        let today: String = sqlx::query_scalar("SELECT CAST(CURRENT_DATE AS CHAR)")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(full["flags"][0]["start_date"], today);
        assert_eq!(
            ids(&flags(&pool, &json!({"business_id":468,"since":null}))
                .await
                .unwrap()),
            ids(&full)
        );
        let incremental = flags(
            &pool,
            &json!({"business_id":"468","since":"2026-01-01 10:00:00"}),
        )
        .await
        .unwrap();
        assert_eq!(ids(&incremental), vec![3, 4, 5, 6]);
        assert_eq!(incremental["flags"][0]["active"], 0);
        let time = chrono::NaiveDateTime::parse_from_str(
            full["server_time"].as_str().unwrap(),
            "%Y-%m-%d %H:%M:%S",
        )
        .unwrap();
        assert!((chrono::Utc::now().naive_utc() - time).num_seconds().abs() < 10);
        assert!(
            flags(&pool, &json!({"business_id":888})).await.unwrap()["flags"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM student_notice_flag")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 7);
        // No implicit creation/migration if the table is unavailable.
        sqlx::query("DROP TABLE student_notice_flag")
            .execute(&pool)
            .await
            .unwrap();
        assert!(flags(&pool, &p).await.is_err());
    }
}
