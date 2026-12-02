//! Read-only Cloud student route/stop assignments lookup.
use crate::device_sync::{legacy_row, reply, scalar, validate_named_fields};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
use std::collections::HashSet;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn request(body: &Value) -> Result<&Value, Value> {
    let p = validate_named_fields(body, "Users", &["user_id"])?;
    let id = &p["user_id"];
    let empty = match id {
        Value::Null | Value::Bool(false) => true,
        Value::String(s) => s.is_empty() || s == "0",
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    };
    if empty {
        return Err(reply(json!(2), "user_id is required", json!([])));
    }
    Ok(p)
}

pub async fn get(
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
        Err(e) => return Json(e),
    };
    match assignments(&pool, &p["user_id"]).await {
        Ok(dto) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([dto]))),
        Err(error) => {
            tracing::error!(%error, "student route stop assignments failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}

fn display(value: &Value) -> Value {
    if value.is_null() {
        json!("")
    } else {
        value.clone()
    }
}
// PHP's explicit (int) casts also accept numeric prefixes in strings.
pub(crate) fn integer(value: &Value) -> i64 {
    if let Value::Bool(b) = value {
        return i64::from(*b);
    }
    if value.is_array() || value.is_object() {
        return i64::from(
            !value
                .as_array()
                .map_or_else(|| value.as_object().unwrap().is_empty(), |a| a.is_empty()),
        );
    }
    let text = scalar(value);
    static NUMBER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pattern = NUMBER.get_or_init(|| {
        regex::Regex::new(r"^[\t\n\r ]*[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?")
            .unwrap()
    });
    pattern
        .find(&text)
        .and_then(|m| m.as_str().trim().parse::<f64>().ok())
        .unwrap_or(0.0) as i64
}

async fn assignments(pool: &MySqlPool, user: &Value) -> Result<Value, Error> {
    let routes = sqlx::query("SELECT ru.id_route, r.route_number, r.route_name FROM route_users ru INNER JOIN routes r ON ru.id_route=r.id_route WHERE ru.user_id=?")
        .bind(scalar(user)).fetch_all(pool).await?;
    let mut runs = Vec::new();
    let mut stops = Vec::new();
    let mut route_assignments = Vec::new();
    let mut seen = HashSet::new();
    for row in routes {
        let route = legacy_row(row)?;
        let number = display(&route["route_number"]);
        let name = display(&route["route_name"]);
        runs.push(json!({"route_id": if route["id_route"].is_null() {Value::Null} else {json!(integer(&route["id_route"]))}, "route_name":name,"route_number":number}));
        let rows = sqlx::query("SELECT su.id_stop, s.stop_number, su.in_out, s.stop_name, rs.order_stop FROM stops_users su INNER JOIN stops s ON su.id_stop=s.id_stop LEFT JOIN routes_stops_relationship rs ON su.id_route=rs.id_route AND su.id_stop=rs.id_stop WHERE su.user_id=? AND su.id_route=? ORDER BY rs.order_stop ASC")
            .bind(scalar(user)).bind(scalar(&route["id_route"])).fetch_all(pool).await?;
        let mut in_stops = Vec::new();
        let mut out_stops = Vec::new();
        for row in rows {
            let stop = legacy_row(row)?;
            let entry = json!({"stop_number":display(&stop["stop_number"]),"stop_name":display(&stop["stop_name"])});
            if integer(&stop["in_out"]) == 2 {
                out_stops.push(entry.clone());
            } else {
                in_stops.push(entry.clone());
            }
            if !stop["id_stop"].is_null() && seen.insert(scalar(&stop["id_stop"])) {
                stops.push(json!({"stop_id":integer(&stop["id_stop"]),"stop_name":entry["stop_name"],"stop_number":entry["stop_number"]}));
            }
        }
        route_assignments.push(json!({"route_number":number,"route_name":name,"in_stops":in_stops,"out_stops":out_stops}));
    }
    Ok(
        json!({"user_id":integer(user),"assigned_runs":runs,"assigned_stops":stops,"route_assignments":route_assignments}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validation_keeps_cloud_codes_and_php_empty_rules() {
        assert_eq!(
            request(&json!({})).unwrap_err(),
            reply(json!(4), "Invalid Json Header", json!([]))
        );
        assert_eq!(
            request(&json!({"ReaxiumParameters":{"Users":{}}})).unwrap_err(),
            reply(json!("1"), "Missing parameter: user_id", json!([]))
        );
        for id in [
            json!(0),
            json!("0"),
            json!(""),
            json!(false),
            json!([]),
            json!({}),
        ] {
            assert_eq!(
                request(&json!({"ReaxiumParameters":{"Users":{"user_id":id}}})).unwrap_err(),
                reply(json!(2), "user_id is required", json!([]))
            );
        }
        assert!(request(&json!({"ReaxiumParameters":{"Users":{"user_id":-1}}})).is_ok());
        assert_eq!(
            request(&json!({"ReaxiumParameters":{"Users":{"user_id":"x UNION SELECT y"}}}))
                .unwrap_err()["ReaxiumResponse"]["code"],
            json!("1")
        );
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
            "/device/Users/getStudentRouteStopAssignments",
            "/school_bus_cloud/device/Users/getStudentRouteStopAssignments",
        ] {
            let app = Router::new()
                .route(path, post(get))
                .layer(Extension(pool.clone()))
                .layer(Extension(crate::auth_sessions::Identity {
                    user_id: 23422,
                    session_id: "assignments-test".into(),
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
            assert_eq!(body, reply(json!(4), "Invalid Json Header", json!([])));
        }
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty STUDENT_ASSIGNMENTS_TEST_DATABASE_URL"]
    async fn mysql_grouping_deduplication_and_unassigned_user() {
        let pool =
            MySqlPool::connect(&std::env::var("STUDENT_ASSIGNMENTS_TEST_DATABASE_URL").unwrap())
                .await
                .unwrap();
        sqlx::raw_sql("CREATE TABLE route_users(user_id BIGINT,id_route BIGINT); CREATE TABLE routes(id_route BIGINT,route_number VARCHAR(50),route_name VARCHAR(50)); CREATE TABLE stops_users(user_id BIGINT,id_route BIGINT,id_stop BIGINT,in_out INT); CREATE TABLE stops(id_stop BIGINT,stop_number VARCHAR(50),stop_name VARCHAR(50)); CREATE TABLE routes_stops_relationship(id_route BIGINT,id_stop BIGINT,order_stop INT); INSERT INTO routes VALUES(10,'AM','Morning'),(20,'PM',NULL); INSERT INTO route_users VALUES(123,10),(123,20),(123,99); INSERT INTO stops VALUES(1,'S1','First'),(2,'S2','Second'),(3,NULL,NULL); INSERT INTO stops_users VALUES(123,10,2,2),(123,10,1,1),(123,10,1,1),(123,20,1,2),(123,20,3,NULL),(123,99,2,1),(999,10,2,1); INSERT INTO routes_stops_relationship VALUES(10,1,1),(10,2,2),(20,1,1);").execute(&pool).await.unwrap();
        let dto = assignments(&pool, &json!(123)).await.unwrap();
        assert_eq!(dto["assigned_runs"].as_array().unwrap().len(), 2);
        assert_eq!(dto["assigned_stops"].as_array().unwrap().len(), 3);
        let routes = dto["route_assignments"].as_array().unwrap();
        let am = routes.iter().find(|r| r["route_number"] == "AM").unwrap();
        assert_eq!(
            am["in_stops"],
            json!([{"stop_name":"First","stop_number":"S1"},{"stop_name":"First","stop_number":"S1"}])
        );
        assert_eq!(
            am["out_stops"],
            json!([{"stop_name":"Second","stop_number":"S2"}])
        );
        let pm = routes.iter().find(|r| r["route_number"] == "PM").unwrap();
        assert_eq!(pm["route_name"], "");
        assert_eq!(pm["in_stops"], json!([{"stop_name":"","stop_number":""}]));
        assert_eq!(
            assignments(&pool, &json!(456)).await.unwrap(),
            json!({"user_id":456,"assigned_runs":[],"assigned_stops":[],"route_assignments":[]})
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM stops_users")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 7);
    }
}
