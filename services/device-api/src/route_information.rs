//! Cloud Routes/getRouteInformationById: read-only device-route lookup.
use crate::device_sync::{legacy_row, reply, scalar, validate_named_fields};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;

pub async fn get(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let p = match validate_named_fields(&body, "Routes", &["id_route", "device_id"]) {
        Ok(p) => p,
        Err(response) => return Json(response),
    };
    match information(&pool, p).await {
        Ok(route) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([route]))),
        Err(error) => {
            tracing::error!(%error,"route information lookup failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}
async fn information(pool: &MySqlPool, p: &Value) -> Result<Value, Error> {
    let device = scalar(&p["device_id"]);
    let id = scalar(&p["id_route"]);
    let row=sqlx::query("SELECT r.id_route,r.route_number,r.route_type,r.route_name,r.route_address,r.overview_polyline,r.routes_stops_count,dr.start_date AS route_start_date,dr.end_date AS route_end_date FROM device_routes dr INNER JOIN routes r ON r.id_route=dr.id_route WHERE dr.device_id=? AND r.id_route=? AND r.status_id=1 LIMIT 1")
        .bind(&device).bind(&id).fetch_optional(pool).await?
        .ok_or_else(||format!("There is no route information by route id: {id} and device_id: {device}"))?;
    let mut route = legacy_row(row)?;
    let groups=sqlx::query("SELECT g.group_name,g.group_description,rg.route_group_id FROM route_group_relationship rg INNER JOIN routes r ON r.id_route=rg.route_id INNER JOIN route_group g ON g.id_route_group=rg.route_group_id WHERE rg.route_id=? AND g.status_id=1")
        .bind(&id).fetch_all(pool).await?.into_iter().map(legacy_row).collect::<Result<Vec<_>,_>>()?;
    route["routes_group_association"] = json!(groups);
    // No explicit ordering/status filter on stops in the Cloud association.
    let rows=sqlx::query("SELECT s.id_stop,s.stop_number,rs.order_stop AS stop_order,rs.stop_ratio,s.stop_name,s.stop_latitude,s.stop_longitude,s.stop_address,st.stop_type_id FROM routes_stops_relationship rs INNER JOIN stops s ON s.id_stop=rs.id_stop LEFT JOIN stop_type st ON st.stop_type_id=s.stop_type_id WHERE rs.id_route=?")
        .bind(&id).fetch_all(pool).await?;
    let mut stops = Vec::new();
    for row in rows {
        let mut stop = legacy_row(row)?;
        let business=sqlx::query("SELECT b.business_id,b.business_name FROM business_stops bs LEFT JOIN business b ON b.business_id=bs.business_id WHERE bs.id_stop=? LIMIT 1")
            .bind(scalar(&stop["id_stop"])).fetch_optional(pool).await?.map(legacy_row).transpose()?.unwrap_or(Value::Null);
        stop["business"] = business;
        stops.push(stop);
    }
    route["stops"] = json!(stops);
    // No users, stop_time, turn-by-turn, or writes in this particular endpoint.
    Ok(route)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn raw_json_validation_codes_on_both_aliases() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/Routes/getRouteInformationById",
            "/school_bus_cloud/Routes/getRouteInformationById",
        ] {
            for (body, code, message) in [
                ("bad JSON", json!(4), "Invalid Json Header"),
                (
                    r#"{"ReaxiumParameters":{"Routes":{}}}"#,
                    json!("1"),
                    "Missing parameter: id_route",
                ),
                (
                    r#"{"ReaxiumParameters":{"Routes":{"id_route":10}}}"#,
                    json!("1"),
                    "Missing parameter: device_id",
                ),
                (
                    r#"{"ReaxiumParameters":{"Routes":{"id_route":"UNION SELECT x","device_id":935}}}"#,
                    json!("1"),
                    "SQL Injection Attack Detected in field id_route",
                ),
            ] {
                let app = Router::new()
                    .route(path, post(get))
                    .layer(Extension(pool.clone()))
                    .layer(Extension(crate::auth_sessions::Identity {
                        user_id: 1,
                        session_id: "test".into(),
                    }));
                let response = app
                    .oneshot(
                        Request::post(path)
                            .header("content-type", "application/x-www-form-urlencoded")
                            .body(Body::from(body))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
                let value: Value = serde_json::from_slice(
                    &response.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                assert_eq!(value, reply(code, message, json!([])));
            }
        }
    }
    #[tokio::test]
    #[ignore = "requires dedicated empty ROUTE_INFORMATION_TEST_DATABASE_URL"]
    async fn mysql_device_association_and_nested_response() {
        let pool =
            MySqlPool::connect(&std::env::var("ROUTE_INFORMATION_TEST_DATABASE_URL").unwrap())
                .await
                .unwrap();
        sqlx::raw_sql(include_str!("route_information_fixture.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let p = json!({"device_id":935,"id_route":10});
        let dto = information(&pool, &p).await.unwrap();
        assert_eq!(dto["route_start_date"], "07:00:00");
        assert_eq!(dto["route_end_date"], "09:30:00");
        assert_eq!(
            dto["routes_group_association"],
            json!([{"group_name":"Active","group_description":"Group","route_group_id":1}])
        );
        let stops = dto["stops"].as_array().unwrap();
        assert_eq!(stops.len(), 2);
        let first = stops.iter().find(|s| s["id_stop"] == 100).unwrap();
        assert_eq!(
            first["business"],
            json!({"business_id":468,"business_name":"School"})
        );
        assert_eq!(first["stop_type_id"], 1);
        let other = stops.iter().find(|s| s["id_stop"] == 200).unwrap();
        assert_eq!(other["business"], Value::Null);
        assert_eq!(other["stop_type_id"], Value::Null);
        assert!(first.get("stop_time").is_none());
        assert!(dto.get("users").is_none());
        assert!(dto.get("turn_by_turn").is_none());
        for (device, route) in [(999, 10), (935, 20), (935, 999)] {
            assert_eq!(
                information(&pool, &json!({"device_id":device,"id_route":route}))
                    .await
                    .unwrap_err()
                    .to_string(),
                format!(
                    "There is no route information by route id: {route} and device_id: {device}"
                )
            );
        }
        assert_eq!(
            information(&pool, &json!({"device_id":935,"id_route":30}))
                .await
                .unwrap()["stops"],
            json!([])
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM device_routes")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 3);
    }
}
