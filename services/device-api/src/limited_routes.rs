//! Cloud's limited route search and read-only download.
use crate::device_sync::{legacy_row, reply, scalar, validate_named_fields};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn request(body: &Value) -> Result<(&Value, i64), String> {
    // Cloud ignores the builder's success flag and reads its empty object on failure.
    let p = validate_named_fields(
        body,
        "Device",
        &["business_id", "route_filter", "deviceId", "limit"],
    )
    .map_err(|_| "Route filter is not provided in the request".to_owned())?;
    let limit = crate::student_assignments::integer(&p["limit"]);
    if limit <= 0 {
        return Err("Limit must be a positive integer".into());
    }
    Ok((p, limit))
}
pub async fn download(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let (p, limit) = match request(&body) {
        Ok(p) => p,
        Err(message) => return Json(reply(json!(3), &message, json!([]))),
    };
    match routes(&pool, p, limit).await {
        Ok(routes) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!(routes))),
        Err(error) => {
            tracing::error!(%error,"limited routes download failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}
fn default(v: &Value, fallback: Value) -> Value {
    if v.is_null() {
        fallback
    } else {
        v.clone()
    }
}
async fn routes(pool: &MySqlPool, p: &Value, limit: i64) -> Result<Vec<Value>, Error> {
    // Number matches take precedence; never mix name matches into these results.
    let filter = format!("%{}%", scalar(&p["route_filter"]).to_ascii_lowercase());
    let mut selected = Vec::new();
    for column in ["route_number", "route_name"] {
        let query=format!("SELECT r.* FROM routes r INNER JOIN business_routes br ON br.id_route=r.id_route INNER JOIN business b ON b.business_id=br.business_id WHERE b.business_id=? AND r.status_id=1 AND LOWER(r.{column}) LIKE ? ORDER BY r.last_update DESC LIMIT ?");
        selected = sqlx::query(&query)
            .bind(scalar(&p["business_id"]))
            .bind(&filter)
            .bind(limit)
            .fetch_all(pool)
            .await?;
        if !selected.is_empty() {
            break;
        }
    }
    if selected.is_empty() {
        return Err("No route information found for the given filter".into());
    }
    let mut result = Vec::new();
    for row in selected {
        let r = legacy_row(row)?;
        let id = scalar(&r["id_route"]);
        let turn = sqlx::query("SELECT * FROM routes_turn_by_turn WHERE id_route=? LIMIT 1")
            .bind(&id)
            .fetch_optional(pool)
            .await?
            .map(legacy_row)
            .transpose()?;
        let stops=sqlx::query("SELECT s.id_stop,s.stop_number,s.stop_name,s.stop_latitude,s.stop_longitude,s.stop_address,s.stop_type_id,rs.order_stop,rs.stop_ratio,rs.stop_time,bs.business_id,b.business_name,b.business_logo FROM routes_stops_relationship rs INNER JOIN stops s ON s.id_stop=rs.id_stop LEFT JOIN business_stops bs ON bs.id_stop=rs.id_stop AND bs.business_id=? LEFT JOIN business b ON b.business_id=bs.business_id WHERE rs.id_route=? ORDER BY rs.order_stop ASC")
            .bind(scalar(&p["business_id"])).bind(&id).fetch_all(pool).await?;
        let mut stop_data = Vec::new();
        let mut users = Vec::new();
        for row in stops {
            let s = legacy_row(row)?;
            if s["id_stop"].is_null() || crate::student_assignments::integer(&s["id_stop"]) == 0 {
                continue;
            }
            let assignments=sqlx::query("SELECT id_stop,user_id,id_route,start_time AS date_init,end_time AS date_end,last_update,in_out FROM stops_users WHERE id_stop=? AND id_route=?")
                .bind(scalar(&s["id_stop"])).bind(&id).fetch_all(pool).await?;
            let mut stop_users = Vec::new();
            for row in assignments {
                let u = legacy_row(row)?;
                users.push(json!({"user_id":u["user_id"],"start_time":u["date_init"],"end_time":u["date_end"]}));
                stop_users.push(u);
            }
            let mut stop = json!({});
            for key in [
                "id_stop",
                "stop_number",
                "stop_name",
                "stop_latitude",
                "stop_longitude",
                "stop_address",
                "stop_type_id",
            ] {
                stop[key] = s[key].clone();
            }
            stop["stop_time"] = default(&s["stop_time"], json!("00:00:00"));
            stop["stop_order"] = default(&s["order_stop"], json!(0));
            stop["stop_ratio"] = default(&s["stop_ratio"], json!(150));
            stop["business"] = json!({"business_id":s["business_id"],"business_name":s["business_name"],"business_logo":s["business_logo"]});
            stop["users"] = json!(stop_users);
            stop_data.push(stop);
        }
        let mut dto = json!({});
        for key in [
            "id_route",
            "route_number",
            "route_name",
            "route_address",
            "routes_stops_count",
            "route_type",
            "overview_polyline",
        ] {
            dto[key] = r[key].clone();
        }
        dto["route_start_date"] = r["start_time"].clone();
        dto["route_end_date"] = r["end_time"].clone();
        dto["users"] = json!(users);
        dto["stops"] = json!(stop_data);
        dto["turn_by_turn"] = turn.map_or(Value::Null, |v| json!([v]));
        result.push(dto);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validation_masks_builder_errors_and_casts_limit() {
        assert_eq!(
            request(&json!({})).unwrap_err(),
            "Route filter is not provided in the request"
        );
        let mut body = json!({"ReaxiumParameters":{"Device":{"business_id":468,"route_filter":"AM","deviceId":-1,"limit":"2.9"}}});
        assert_eq!(request(&body).unwrap().1, 2);
        body["ReaxiumParameters"]["Device"]["limit"] = json!(0);
        assert_eq!(
            request(&body).unwrap_err(),
            "Limit must be a positive integer"
        );
        body["ReaxiumParameters"]["Device"]["limit"] = Value::Null;
        assert_eq!(
            request(&body).unwrap_err(),
            "Route filter is not provided in the request"
        );
    }
    #[tokio::test]
    async fn validation_http_envelope_on_both_aliases() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/device/Device/downloadLimitedRoutes",
            "/school_bus_cloud/device/Device/downloadLimitedRoutes",
        ] {
            let app = Router::new()
                .route(path, post(download))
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
                reply(
                    json!(3),
                    "Route filter is not provided in the request",
                    json!([])
                )
            );
        }
    }
    #[tokio::test]
    #[ignore = "requires dedicated empty LIMITED_ROUTES_TEST_DATABASE_URL"]
    async fn mysql_priority_nested_response_and_no_device_association() {
        let pool = MySqlPool::connect(&std::env::var("LIMITED_ROUTES_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("limited_routes_fixture.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let mut p = json!({"business_id":468,"route_filter":"am","deviceId":99999,"limit":10});
        let found = routes(&pool, &p, 10).await.unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0]["id_route"], 2);
        let r = &found[1];
        assert_eq!(r["id_route"], 1);
        assert_eq!(r["users"].as_array().unwrap().len(), 2);
        assert_eq!(r["stops"][0]["id_stop"], 20);
        assert_eq!(r["stops"][0]["stop_time"], "00:00:00");
        assert_eq!(r["stops"][0]["stop_ratio"], 150);
        assert_eq!(r["stops"][0]["business"]["business_id"], Value::Null);
        assert_eq!(r["turn_by_turn"][0]["provider"], "test");
        assert_eq!(found[0]["turn_by_turn"], Value::Null);
        assert_eq!(routes(&pool, &p, 1).await.unwrap().len(), 1);
        p["route_filter"] = json!("onlyname");
        assert_eq!(routes(&pool, &p, 10).await.unwrap()[0]["id_route"], 3);
        p["business_id"] = json!(999);
        assert_eq!(
            routes(&pool, &p, 10).await.unwrap_err().to_string(),
            "No route information found for the given filter"
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM device_routes")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }
}
