//! Cloud UserAccess/validateAccessInDevice: validates a business login, without
//! issuing sessions, changing attendance, or updating the device.
mod profile;
use crate::device_sync::{legacy_row, reply, scalar, validate_named_fields};
use crate::student_assignments::integer;
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;
const OFFSET: &str = "Trying to access array offset on value of type null";
async fn rows(pool: &MySqlPool, sql: &str, args: &[Value]) -> Result<Vec<Value>, Error> {
    let mut q = sqlx::query(sql);
    for value in args {
        q = q.bind(if value.is_null() {
            None
        } else {
            Some(scalar(value))
        });
    }
    q.fetch_all(pool)
        .await?
        .into_iter()
        .map(legacy_row)
        .collect()
}
async fn one(pool: &MySqlPool, sql: &str, args: &[Value]) -> Result<Option<Value>, Error> {
    Ok(rows(pool, sql, args).await?.into_iter().next())
}
pub async fn validate(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let p = match validate_named_fields(&body, "UserAccess", &["access_type_id", "device_serial"]) {
        Ok(p) => p,
        Err(e) => return Json(e),
    };
    match access(&pool, p).await {
        Ok(user) => Json(reply(
            json!(0),
            "SUCCESSFUL REQUEST",
            json!([{"user":user}]),
        )),
        // Credential entities can be attached to the legacy response. Never log them.
        Err(e) => {
            tracing::debug!("device login validation failed");
            Json(reply(json!(3), &e.to_string(), json!([])))
        }
    }
}
async fn access(pool: &MySqlPool, p: &Value) -> Result<Value, Error> {
    let access_type = match &p["access_type_id"] {
        Value::Bool(true) => 1,
        Value::Number(n) => n.as_f64().filter(|n| n.fract() == 0.0).unwrap_or(-1.0) as i64,
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.fract() == 0.0)
            .unwrap_or(-1.0) as i64,
        _ => -1,
    };
    let (fields, column, missing) = match access_type {
        1 => (
            vec!["username", "password"],
            "user_login_name",
            "No user found by user and password",
        ),
        3 => (vec!["card_code"], "rfid_code", "No user found by rfid code"),
        4 => (
            vec!["document_id"],
            "document_id",
            "No user found by document id",
        ),
        2 => return Err("Undefined variable $userByCredentials".into()),
        _ => return Err(format!("Invalid access type id {}", scalar(&p["access_type_id"])).into()),
    };
    let wrapped = json!({"ReaxiumParameters":{"UserAccess":p}});
    validate_named_fields(&wrapped, "UserAccess", &fields).map_err(|e| {
        e["ReaxiumResponse"]["message"]
            .as_str()
            .unwrap_or("Invalid request")
            .to_owned()
    })?;
    let credentials = one(
        pool,
        &format!("SELECT * FROM user_access_data WHERE `{column}`=? LIMIT 1"),
        &[p[fields[0]].clone()],
    )
    .await?
    .ok_or(missing)?;
    if access_type == 1 {
        let password = scalar(&p["password"]);
        let hash = scalar(&credentials["user_hash_password"]);
        let valid = tokio::task::spawn_blocking(move || {
            bcrypt::verify(password, hash.trim()).unwrap_or(false)
        })
        .await?;
        if !valid {
            return Err("The password that you've entered is incorrect.".into());
        }
    }
    let user = one(
        pool,
        if access_type == 4 {
            "SELECT * FROM users WHERE user_id=? AND user_type_id=4 LIMIT 1"
        } else {
            "SELECT * FROM users WHERE user_id=? LIMIT 1"
        },
        &[credentials["user_id"].clone()],
    )
    .await?
    .ok_or(OFFSET)?;
    let mut user = profile::load(pool, user, access_type != 4).await?;
    if access_type != 4 {
        if integer(&user["user_type_id"]) == 3 {
            user["UserRelationship"] = profile::children(pool, &user["user_id"]).await?;
        }
        user["stakeholders"] = json!(profile::contacts(pool, &user["user_id"]).await?);
    }
    user["credentials"] = credentials;
    let role = user
        .get("user_type")
        .and_then(|v| v.get("user_type_id"))
        .ok_or(OFFSET)?;
    if ![1, 4, 5, 7, 8, 9, 10, 13].contains(&integer(role)) {
        return Err("Insufficient Privileges".into());
    }
    let device = one(
        pool,
        "SELECT device_id FROM reaxium_device WHERE device_serial=? LIMIT 1",
        &[p["device_serial"].clone()],
    )
    .await?
    .ok_or(OFFSET)?;
    let businesses=rows(pool,"SELECT b.business_id FROM device_business db INNER JOIN business b ON b.business_id=db.business_id WHERE db.device_id=?",&[device["device_id"].clone()]).await?;
    if businesses.is_empty() {
        return Err("Invalid Access, the device dont have any business configuration".into());
    }
    if !businesses
        .iter()
        .any(|b| integer(&b["business_id"]) == integer(&user["business_id"]))
    {
        return Err(
            "Invalid Access, there is no business relation between the device and the user".into(),
        );
    }
    Ok(user)
}
#[cfg(test)]
mod tests;
