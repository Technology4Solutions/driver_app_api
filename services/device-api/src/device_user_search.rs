//! Cloud Users/allUsersWithFilterForDevice: request-supplied business scope.
use crate::device_sync::{legacy_row, reply, scalar, validate_named_fields};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;
pub async fn search(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let p = match validate_named_fields(&body, "Users", &["filter"]) {
        Ok(p) => p,
        Err(e) => return Json(e),
    };
    match users(&pool, p).await {
        Ok(users) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!(users))),
        Err(error) => {
            tracing::error!(%error,"device user search failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}
fn equals_one(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() == Some(1.0),
        Value::String(s) => s.trim().parse::<f64>().ok() == Some(1.0),
        _ => false,
    }
}
async fn users(pool: &MySqlPool, p: &Value) -> Result<Vec<Value>, Error> {
    let filter = &p["filter"];
    if filter.is_array() || filter.is_object() {
        return Err(
            "strtoupper(): Argument #1 ($string) must be of type string, array given".into(),
        );
    }
    let name = format!("%{}%", scalar(filter).to_ascii_uppercase());
    let document = format!("%{}%", scalar(filter));
    let mut sql=String::from("SELECT u.* FROM users u WHERE (UPPER(CONCAT(u.first_name,' ',u.first_last_name)) LIKE ? OR u.document_id LIKE ?) AND u.status_id=1");
    let business = &p["business_id"];
    let master = &p["business_master_id"];
    let mut scope = Vec::new();
    if !equals_one(business) {
        if !equals_one(&p["use_type_in_session"]) {
            if business.is_null() || scalar(business).is_empty() {
                // Cloud's helper interpolates an absent owner into '(business_id_owner =)',
                // which fails before user lookup. Preserve that failure, not a new fallback.
                sqlx::query("SELECT business_id_worker FROM business_relationship WHERE (business_id_owner =)").fetch_all(pool).await?;
            }
            let children = sqlx::query(
                "SELECT business_id_worker FROM business_relationship WHERE business_id_owner=?",
            )
            .bind(scalar(business))
            .fetch_all(pool)
            .await?;
            for child in children {
                scope.push(legacy_row(child)?["business_id_worker"].clone());
            }
            scope.push(business.clone());
            sql.push_str(&format!(
                " AND u.business_id IN ({})",
                vec!["?"; scope.len()].join(",")
            ));
        }
        sql.push_str(" AND u.business_master_id=?");
    }
    sql.push_str(" ORDER BY u.first_name ASC,u.first_last_name ASC");
    let mut query = sqlx::query(&sql).bind(name).bind(document);
    for id in scope {
        query = query.bind(if id.is_null() {
            None
        } else {
            Some(scalar(&id))
        });
    }
    if !equals_one(business) {
        query = query.bind(if master.is_null() {
            None
        } else {
            Some(scalar(master))
        });
    }
    let rows = query.fetch_all(pool).await?;
    if rows.is_empty() {
        return Err("No Users found".into());
    }
    let mut result = Vec::new();
    for row in rows {
        let mut user = legacy_row(row)?;
        user["user_type"] = sqlx::query("SELECT * FROM user_type WHERE user_type_id=? LIMIT 1")
            .bind(scalar(&user["user_type_id"]))
            .fetch_optional(pool)
            .await?
            .map(legacy_row)
            .transpose()?
            .unwrap_or(Value::Null);
        user["business"] = sqlx::query("SELECT * FROM business WHERE business_id=? LIMIT 1")
            .bind(scalar(&user["business_id"]))
            .fetch_optional(pool)
            .await?
            .map(legacy_row)
            .transpose()?
            .unwrap_or(Value::Null);
        result.push(user);
    }
    Ok(result)
}
#[cfg(test)]
mod tests;
