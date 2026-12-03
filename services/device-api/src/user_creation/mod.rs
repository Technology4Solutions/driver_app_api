//! Cloud Users/createUser: transactional user graph with legacy response behavior.
mod activation;
mod related;
mod stakeholder;
mod store;
use crate::device_sync::{legacy_row, reply, scalar, validate_named_fields};
use crate::student_assignments::integer;
use axum::{body::Bytes, extract::rejection::BytesRejection, http::HeaderMap, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
pub use stakeholder::create as create_stakeholder;
use store::Store;
type Error = Box<dyn std::error::Error + Send + Sync>;
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a Value, Error> {
    v.get(key)
        .ok_or_else(|| format!("Undefined array key \"{key}\"").into())
}
fn list(v: &Value) -> Result<Vec<Value>, Error> {
    match v {
        Value::Array(a) => Ok(a.clone()),
        Value::Object(o) => Ok(o.values().cloned().collect()),
        _ => Err("count(): Argument #1 ($value) must be of type Countable|array".into()),
    }
}
fn empty(v: &Value) -> bool {
    matches!(v, Value::Null | Value::Bool(false))
        || v == &json!(0)
        || v == &json!("")
        || v == &json!("0")
        || v == &json!([])
        || v == &json!({})
}
fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()
}
pub async fn create(
    Extension(identity): Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let p = match validate_named_fields(&body, "Users", &[]) {
        Ok(p) => p.clone(),
        Err(e) => return Json(e),
    };
    match run(
        &pool,
        p,
        identity.user_id,
        headers
            .get("host")
            .and_then(|h| h.to_str().ok())
            .unwrap_or(""),
    )
    .await
    {
        Ok(response) => Json(response),
        Err(e) => {
            tracing::error!(error=%e,"user creation failed");
            Json(reply(json!(3), &e.to_string(), json!([])))
        }
    }
}
async fn changed(s: &mut Store<'_>, u: &Value) -> Result<bool, Error> {
    let Some(id) = u.get("user_id").filter(|v| !v.is_null()) else {
        return Ok(false);
    };
    let email = field(u, "email")?;
    if empty(email) {
        return Ok(false);
    }
    Ok(s.one(
        "SELECT email FROM users WHERE user_id=? LIMIT 1",
        &[id.clone()],
    )
    .await?
    .is_some_and(|r| r["email"] != *email))
}
async fn run(pool: &MySqlPool, p: Value, uid: i64, host: &str) -> Result<Value, Error> {
    run_mode(pool, p, uid, host, false).await
}
async fn run_mode(
    pool: &MySqlPool,
    mut p: Value,
    uid: i64,
    host: &str,
    stakeholder: bool,
) -> Result<Value, Error> {
    let user = field(&p, "Users")?;
    let kind = integer(field(user, "user_type_id")?);
    let mut conn = pool.acquire().await?;
    let mut s = Store::new(&mut conn, uid);
    if kind != 2
        && kind != 4
        && (user.get("user_id").is_none_or(Value::is_null) || changed(&mut s, user).await?)
    {
        let email = field(user, "email")?;
        if !empty(email)
            && s.one(
                "SELECT user_id FROM users WHERE email=? LIMIT 1",
                &[email.clone()],
            )
            .await?
            .is_some()
        {
            return Ok(reply(
                json!(99),
                "Email user already exists in the system, please use another",
                p.clone(),
            ));
        }
    }
    if kind == 3 || kind == 4 {
        let business = field(user, "business_id")?;
        let b = s
            .one(
                "SELECT business_id,business_type_id FROM business WHERE business_id=? LIMIT 1",
                &[business.clone()],
            )
            .await?;
        let Some(b) = b else {
            return Err("Selected school has no county".into());
        };
        if integer(&b["business_type_id"]) == 1 {
            let owner=s.one("SELECT business_id_owner FROM business_relationship WHERE business_id_worker=? LIMIT 1",&[business.clone()]).await?;
            let Some(owner) = owner else {
                return Err("Selected school has no county".into());
            };
            p["Users"]["business_id"] = owner["business_id_owner"].clone();
        }
    }
    drop(s);
    drop(conn);
    let mut tx = pool.begin().await?;
    let mut s = Store::new(&mut tx, uid);
    let mut graph_failed = false;
    let result = match save_graph(&mut s, &mut p, !stakeholder).await {
        Ok(user) if stakeholder => stakeholder::link(&mut s, &p, user).await,
        Ok(user) => Ok(user),
        Err(error) => {
            graph_failed = true;
            let database = error
                .downcast_ref::<sqlx::Error>()
                .is_some_and(|e| matches!(e, sqlx::Error::Database(_)));
            if database {
                Err(error)
            } else if stakeholder {
                Err("Trying to access array offset on value of type null".into())
            } else {
                Err(error)
            }
        }
    };
    drop(s);
    let result = match result {
        Ok(result) => {
            tx.commit().await?;
            result
        }
        Err(e) => {
            tx.rollback().await?;
            tracing::error!(error=%e,"user graph transaction failed");
            // Cloud maps PDO exceptions broadly, and swallows other helper exceptions.
            if graph_failed
                && e.downcast_ref::<sqlx::Error>()
                    .is_some_and(|e| matches!(e, sqlx::Error::Database(_)))
            {
                return Err("The ID can't be repeated. The ID already exist".into());
            }
            if stakeholder {
                return Err(e);
            }
            return Err("Please define a StudentID".into());
        }
    };
    let result = if kind == 8 && !stakeholder {
        activation::utility(&p, &result, host).await?
    } else {
        result
    };
    if empty(&result) {
        return Err("Please define a StudentID".into());
    }
    Ok(reply(json!(0), "SUCCESSFUL REQUEST", json!([result])))
}
async fn save_graph(s: &mut Store<'_>, p: &mut Value, send_welcome: bool) -> Result<Value, Error> {
    let edited = changed(s, &p["Users"]).await?;
    if p["Users"].get("document_id").is_none_or(empty) {
        p["Users"]["document_id"] = json!(document(s, &p["Users"]).await?);
    }
    field(&p["Users"], "birthdate")?;
    let mut result = s.entity("users", p["Users"].clone(), true).await?;
    let id = result["user_id"].clone();
    let kind = integer(&result["user_type_id"]);
    related::save(s, p, &mut result, kind, &id).await?;
    if [1, 2, 3, 4, 5, 7, 8].contains(&kind) {
        let doc = p["Users"]["document_id"].clone();
        if s.one("SELECT user_access_data_id FROM user_access_data WHERE user_id=? AND access_type_id=4 LIMIT 1",&[id.clone()]).await?.is_some(){s.exec("UPDATE user_access_data SET document_id=? WHERE user_id=? AND access_type_id=4",&[doc,id.clone()]).await?;}
  else{s.entity("user_access_data",json!({"user_id":id,"access_type_id":4,"document_id":doc,"status_id":1}),false).await?;}
    }
    if kind != 2 && send_welcome {
        activation::welcome(s, &result, edited).await;
    }
    if kind == 2 && p.get("Students").is_some() {
        let students = list(&p["Students"])?;
        if let Some(student) = students.first() {
            let dept = &student["grade_id"]["department_id"];
            if integer(dept) > 0 {
                s.exec(
                    "DELETE FROM department_users WHERE user_id=?",
                    &[id.clone()],
                )
                .await?;
                s.entity(
                    "department_users",
                    json!({"user_id":id,"department_id":dept}),
                    false,
                )
                .await?;
            }
        }
    }
    Ok(result)
}
async fn document(s: &mut Store<'_>, user: &Value) -> Result<String, Error> {
    let business = field(user, "business_id")?;
    let kind = integer(field(user, "user_type_id")?);
    let b = s
        .one(
            "SELECT business_name FROM business WHERE business_id=? AND status_id=1 LIMIT 1",
            &[business.clone()],
        )
        .await?
        .ok_or("Inactive business")?;
    let seq = s
        .one(
            "SELECT * FROM business_sequences WHERE business_id=? LIMIT 1",
            &[business.clone()],
        )
        .await?
        .ok_or_else(|| format!("No sequence found for the business: {}", scalar(business)))?;
    let (prefix, column) = match kind {
        1 => ("admin_", "administrator_id_sequence"),
        2 => ("", "student_id_sequence"),
        3 => ("parent_", "stakeholder_id_sequence"),
        4 => ("driver_", "driver_id_sequence"),
        5 => ("client_", "client_id_sequence"),
        6 => ("cc_", "callcenter_id_sequence"),
        7 => ("teacher_", "teacher_id_sequence"),
        8 => ("dataadmin_", "dataadmin_id_sequence"),
        9 => ("crisisuser_", "crisisuser_id_sequence"),
        10 => ("votinguseragent_", "votinguseragent_id_sequence"),
        11 => ("externalthirdparties_", "externalthirdparties_id_sequence"),
        12 => ("automatization", "automatization_id_sequence"),
        13 => ("attendant", "attendant_id_sequence"),
        14 => ("other", "reunificationother_id_sequence"),
        _ => return Err("Undefined sequenceValue".into()),
    };
    let number = integer(field(&seq, column)?) + 1;
    s.exec(
        &format!("UPDATE business_sequences SET `{column}`=? WHERE business_id=?"),
        &[json!(number), business.clone()],
    )
    .await?;
    let initials = scalar(&b["business_name"])
        .split(' ')
        .filter_map(|s| s.chars().next())
        .collect::<String>();
    Ok(format!("{prefix}{initials}{number:02}"))
}
#[cfg(test)]
mod stakeholder_tests;
#[cfg(test)]
mod tests;
