//! Driver referral endpoints ported from Cloud ReferralController.
mod read;
mod write;
#[cfg(test)]
mod tests;

use crate::device_sync::{reply, scalar, validate_named_fields};
use crate::student_assignments::integer;
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Value};
use sqlx::{mysql::{MySqlQueryResult, MySqlRow}, Column, MySqlConnection, MySqlPool, Row, TypeInfo};
type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Copy)]
enum Action { Save, Edit, List, Detail, Behaviors }
impl Action {
    fn required(self) -> &'static [&'static str] {
        match self {
            Self::Save => &["business_id", "submitter_user_id"],
            Self::Edit => &["referral_id", "submitter_user_id"],
            Self::List => &["submitter_user_id"],
            Self::Detail => &["referral_id", "requester_user_id", "requester_role"],
            Self::Behaviors => &["business_id"],
        }
    }
}
fn parameters(body: &Value, action: Action) -> Result<&Value, String> {
    validate_named_fields(body, "Referral", action.required())
        .map_err(|e| scalar(&e["ReaxiumResponse"]["message"]))
}
async fn handle(pool: MySqlPool, body: Result<Bytes, BytesRejection>, action: Action) -> Json<Value> {
    // Cloud reads raw php://input, independent of Content-Type.
    let body = body.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let result = match parameters(&body, action) {
        Err(message) => Err(message.into()),
        Ok(p) => match action {
            Action::Save => write::save(&pool, p).await,
            Action::Edit => write::edit(&pool, p).await,
            Action::List => read::list(&pool, p).await,
            Action::Detail => read::detail(&pool, p).await,
            Action::Behaviors => read::behaviors(&pool, p).await,
        }
    };
    match result {
        Ok(data) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([data]))),
        Err(error) => {
            tracing::error!(%error, "referral request failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}
macro_rules! endpoint {
    ($name:ident, $action:ident) => {
        pub async fn $name(
            _identity: Extension<crate::auth_sessions::Identity>,
            Extension(pool): Extension<MySqlPool>,
            body: Result<Bytes, BytesRejection>,
        ) -> Json<Value> { handle(pool, body, Action::$action).await }
    };
}
endpoint!(save, Save);
endpoint!(edit, Edit);
endpoint!(list_for_driver, List);
endpoint!(detail, Detail);
endpoint!(list_behavior_items, Behaviors);

fn now() -> String { Utc::now().format("%Y-%m-%d %H:%M:%S").to_string() }
fn present<'a>(p: &'a Value, key: &str) -> Option<&'a Value> { p.get(key).filter(|v| !v.is_null()) }
fn optional(p: &Value, key: &str) -> Value { present(p,key).cloned().unwrap_or(Value::Null) }
fn default(p: &Value, key: &str, fallback: Value) -> Value {present(p,key).cloned().unwrap_or(fallback)}
fn nonempty(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty() && s != "0",
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}
fn values(value: &Value) -> Vec<&Value> {
    match value { Value::Array(a) => a.iter().collect(), Value::Object(o) => o.values().collect(), _ => vec![] }
}
fn ids(value: &Value, key: &str) -> Vec<i64> {
    values(value).into_iter().map(|v| integer(if v.is_array() || v.is_object() {&v[key]} else {v})).filter(|id| *id > 0).collect()
}

// Raw PDO fetches return SQL date strings, unlike Cake entity ISO serialization.
fn row(row: MySqlRow) -> Result<Value, Error> {
    let mut replacements = Vec::new();
    for (index, column) in row.columns().iter().enumerate() {
        let value = match column.type_info().name() {
            "DATETIME" | "TIMESTAMP" => Some(row.try_get::<Option<DateTime<Utc>>, _>(index)?.map(|d|json!(d.format("%Y-%m-%d %H:%M:%S").to_string())).unwrap_or(Value::Null)),
            "DATE" => Some(row.try_get::<Option<NaiveDate>, _>(index)?.map(|d|json!(d.to_string())).unwrap_or(Value::Null)),
            "BOOLEAN" => Some(row.try_get::<Option<bool>, _>(index)?.map(|b|json!(i32::from(b))).unwrap_or(Value::Null)),
            _ => None,
        };
        if let Some(value) = value { replacements.push((column.name().to_owned(), value)); }
    }
    let mut result = crate::device_sync::legacy_row(row)?;
    for (key,value) in replacements {result[key] = value;}
    Ok(result)
}
fn query<'a>(sql: &'a str, values: Vec<Value>) -> Result<sqlx::query::Query<'a, sqlx::MySql, sqlx::mysql::MySqlArguments>, Error> {
    let mut q = sqlx::query(sql);
    for value in values {
        q = match value {
            Value::Null => q.bind(None::<String>),
            Value::String(s) => q.bind(s),
            Value::Number(n) if n.is_i64() => q.bind(n.as_i64().unwrap()),
            Value::Number(n) if n.is_u64() => q.bind(n.as_u64().unwrap()),
            Value::Number(n) => q.bind(n.as_f64().unwrap()),
            Value::Bool(b) => q.bind(i32::from(b)),
            _ => return Err("Array to string conversion".into()),
        };
    }
    Ok(q)
}
async fn execute(conn: &mut MySqlConnection, sql: &str, args: Vec<Value>) -> Result<MySqlQueryResult, Error> {
    Ok(query(sql,args)?.execute(conn).await?)
}
async fn rows(pool: &MySqlPool, sql: &str, args: Vec<Value>) -> Result<Vec<Value>, Error> {
    query(sql,args)?.fetch_all(pool).await?.into_iter().map(row).collect()
}
