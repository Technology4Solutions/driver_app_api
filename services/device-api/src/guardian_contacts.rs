//! Read-only Cloud guardian contacts and supplied-business scope.
use crate::device_sync::{reply, scalar, validate_named_fields};
use crate::student_assignments::integer;
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
use std::collections::HashMap;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn empty(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => true,
        Value::String(s) => s.is_empty() || s == "0",
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}
fn request(body: &Value) -> Result<&Value, Value> {
    let p = validate_named_fields(body, "Users", &["user_id", "business_id"])?;
    if empty(&p["user_id"]) || empty(&p["business_id"]) {
        return Err(reply(
            json!(2),
            "user_id and business_id are required",
            json!([]),
        ));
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
        Err(response) => return Json(response),
    };
    match contacts(&pool, p).await {
        Ok(dto) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([dto]))),
        Err(error) => {
            tracing::error!(%error,"guardian contact lookup failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}
// PHP trim() uses this ASCII character set, rather than Unicode whitespace.
fn trim(s: &str) -> &str {
    s.trim_matches([' ', '\t', '\n', '\r', '\0', '\u{000b}'])
}
fn append(existing: &mut String, value: &str) {
    if value.is_empty() {
        return;
    }
    if existing.is_empty() {
        *existing = value.to_owned();
        return;
    }
    if existing
        .split(", ")
        .any(|v| trim(v).eq_ignore_ascii_case(value))
    {
        return;
    }
    existing.push_str(", ");
    existing.push_str(value);
}
type ContactRow = (i64, String, Option<String>, Option<String>);
fn merge(rows: Vec<ContactRow>) -> Vec<Value> {
    let mut positions = HashMap::new();
    let mut guardians: Vec<(String, String, String)> = Vec::new();
    for (id, name, phone, kind) in rows {
        let phone = trim(phone.as_deref().unwrap_or(""));
        let kind = trim(kind.as_deref().unwrap_or(""));
        if let Some(&index) = positions.get(&id) {
            let entry: &mut (String, String, String) = &mut guardians[index];
            append(&mut entry.1, phone);
            append(&mut entry.2, kind);
        } else {
            positions.insert(id, guardians.len());
            guardians.push((trim(&name).into(), phone.into(), kind.into()));
        }
    }
    guardians.into_iter().map(|(name,phone,kind)|json!({"guardian_name":name,"guardian_phone":phone,"guardian_type":kind})).collect()
}
async fn contacts(pool: &MySqlPool, p: &Value) -> Result<Value, Error> {
    let user = scalar(&p["user_id"]);
    let business = integer(&p["business_id"]);
    // Business 1 bypasses only business scope, never the student-type condition.
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM users u WHERE u.user_id=? AND u.user_type_id=2 AND (?=1 OR u.business_id=? OR u.business_id IN (SELECT business_id_worker FROM business_relationship WHERE business_id_owner=?))")
        .bind(&user).bind(business).bind(business).bind(business).fetch_one(pool).await?;
    let guardians = if count > 0 {
        let rows:Vec<ContactRow>=sqlx::query_as("SELECT CAST(g.user_id AS SIGNED),TRIM(CONCAT(IFNULL(g.first_name,''),' ',IFNULL(g.first_last_name,''))),pn.phone_number,st.stakeholder_type_name FROM users_relationship ur INNER JOIN stakeholders s ON s.stakeholder_id=ur.stakeholder_id INNER JOIN users g ON g.user_id=s.user_id LEFT JOIN phone_numbers_relationship pnr ON pnr.user_id=g.user_id LEFT JOIN phone_numbers pn ON pn.phone_number_id=pnr.phone_number_id LEFT JOIN stakeholder_type st ON FIND_IN_SET(st.stakeholder_type_id,ur.stakeholder_type_id) WHERE ur.user_id=? AND g.status_id=1 ORDER BY g.first_last_name ASC")
            .bind(&user).fetch_all(pool).await?;
        merge(rows)
    } else {
        Vec::new()
    };
    Ok(json!({"user_id":integer(&p["user_id"]),"guardians":guardians}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validation_and_whole_entry_merging() {
        assert_eq!(
            request(&json!({})).unwrap_err(),
            reply(json!(4), "Invalid Json Header", json!([]))
        );
        assert_eq!(
            request(&json!({"ReaxiumParameters":{"Users":{"user_id":123}}})).unwrap_err(),
            reply(json!("1"), "Missing parameter: business_id", json!([]))
        );
        for field in ["user_id", "business_id"] {
            for value in [json!(0), json!("0"), json!(""), json!(false), json!([])] {
                let mut body =
                    json!({"ReaxiumParameters":{"Users":{"user_id":123,"business_id":468}}});
                body["ReaxiumParameters"]["Users"][field] = value;
                assert_eq!(
                    request(&body).unwrap_err(),
                    reply(json!(2), "user_id and business_id are required", json!([]))
                );
            }
        }
        assert_eq!(merge(vec![(1," Jane Smith ".into(),Some(" 12345678 ".into()),Some("Pickup Emergency".into())),(1,"ignored".into(),Some("5678".into()),Some("Pickup".into())),(1,"ignored".into(),Some("5678".into()),Some("pickup".into())),(2," Bob ".into(),None,None)]),json!([{"guardian_name":"Jane Smith","guardian_phone":"12345678, 5678","guardian_type":"Pickup Emergency, Pickup"},{"guardian_name":"Bob","guardian_phone":"","guardian_type":""}]).as_array().unwrap().clone());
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
            "/device/Users/getStudentGuardianContact",
            "/school_bus_cloud/device/Users/getStudentGuardianContact",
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
    #[ignore = "requires dedicated empty GUARDIAN_CONTACTS_TEST_DATABASE_URL"]
    async fn mysql_scope_and_multi_phone_multi_type_contacts() {
        let pool =
            MySqlPool::connect(&std::env::var("GUARDIAN_CONTACTS_TEST_DATABASE_URL").unwrap())
                .await
                .unwrap();
        sqlx::raw_sql(include_str!("guardian_contacts_fixture.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let expected = json!({"user_id":123,"guardians":[{"guardian_name":"Jane Smith","guardian_phone":"12345678, 5678","guardian_type":"Parent, Pickup"},{"guardian_name":"Bob Zed","guardian_phone":"","guardian_type":""}]});
        for business in [468, 500, 1] {
            let result = contacts(&pool, &json!({"user_id":123,"business_id":business}))
                .await
                .unwrap();
            // SQL leaves order of phones/types within a guardian unspecified.
            assert_eq!(
                result["guardians"][0]["guardian_name"],
                expected["guardians"][0]["guardian_name"]
            );
            let phones = result["guardians"][0]["guardian_phone"].as_str().unwrap();
            assert_eq!(phones.split(", ").count(), 2);
            assert!(phones.contains("12345678"));
            assert!(phones.split(", ").any(|p| p == "5678"));
            let types = result["guardians"][0]["guardian_type"].as_str().unwrap();
            assert_eq!(types.split(", ").count(), 2);
            assert!(types.contains("Parent"));
            assert!(types.contains("Pickup"));
            assert_eq!(result["guardians"][1], expected["guardians"][1]);
            assert_eq!(result["guardians"].as_array().unwrap().len(), 2);
        }
        for (user, business) in [(123, 999), (999, 468), (124, 1), (123, 600)] {
            assert_eq!(
                contacts(&pool, &json!({"user_id":user,"business_id":business}))
                    .await
                    .unwrap(),
                json!({"user_id":user,"guardians":[]})
            );
        }
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users_relationship")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 4);
    }
}
