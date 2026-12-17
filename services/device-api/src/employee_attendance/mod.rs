//! Port of Cloud EmployeeAttendanceController::save and EmployeeAttendanceSavingLogic.
mod repository;
use crate::device_sync::{reply, scalar, unsafe_field, validate_named_fields};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use chrono::{NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::{json, Map, Value};
use sqlx::MySqlPool;
use std::{collections::HashSet, time::Instant};
type Error = Box<dyn std::error::Error + Send + Sync>;

const REQUIRED: &[&str] = &["user_id", "device_id", "access_type_id", "latitude", "longitude", "datetime", "traffic_type_id"];

fn parameters(body: &Value) -> Result<Vec<Value>, String> {
    let p = validate_named_fields(body, "EmployeeAttendance", &[])
        .map_err(|e| scalar(&e["ReaxiumResponse"]["message"]))?;
    let first = match p {
        Value::Array(a) => a.first(),
        Value::Object(o) => o.get("0"),
        _ => None,
    }.filter(|v| v.is_array() || v.is_object()).ok_or("Missing or invalid parameter: 0")?;
    // Cloud's nested validator checks record zero only, not every record.
    for &name in REQUIRED {
        let value = first.get(name).filter(|v| !v.is_null())
            .ok_or_else(|| format!("Missing parameter: {name}"))?;
        if let Some(field) = unsafe_field(value, name) {
            return Err(format!("SQL Injection Attack Detected in field {field}"));
        }
    }
    Ok(match p {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o.values().cloned().collect(),
        _ => unreachable!(),
    })
}
fn field<'a>(record: &'a Value, name: &str) -> Result<&'a Value, Error> {
    record.get(name).ok_or_else(|| format!("Undefined array key \"{name}\"").into())
}

// Device sends SQL date strings. Cloud strtotime also accepts ISO timestamps,
// date-only values and falls back to the epoch for unparseable strings.
fn datetime(value: &Value) -> Result<NaiveDateTime, Error> {
    if value.is_array() || value.is_object() {
        return Err("strtotime(): Argument #1 ($datetime) must be of type string, array given".into());
    }
    let value = scalar(value);
    let value = value.trim();
    if let Ok(date) = chrono::DateTime::parse_from_rfc3339(value) {
        return Ok(date.with_timezone(&Utc).naive_utc());
    }
    for format in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M", "%m/%d/%Y %H:%M:%S"] {
        if let Ok(date) = NaiveDateTime::parse_from_str(value, format) { return Ok(date); }
    }
    for format in ["%Y-%m-%d", "%m/%d/%Y"] {
        if let Ok(date) = NaiveDate::parse_from_str(value, format) { return Ok(date.and_hms_opt(0, 0, 0).unwrap()); }
    }
    Ok(Utc.timestamp_opt(0, 0).unwrap().naive_utc())
}
fn record_key(record: &Value) -> Result<String, Error> {
    Ok(format!("{}_{}_{}", scalar(field(record,"user_id")?), scalar(field(record,"datetime")?), scalar(field(record,"device_id")?)))
}
struct Day { date: String, records: Vec<Value> }
struct User { key: String, id: Value, days: Vec<Day> }
fn group(records: Vec<Value>) -> Result<Vec<User>, Error> {
    let mut users: Vec<User> = Vec::new();
    for record in records {
        let key = scalar(field(&record, "user_id")?);
        let date = datetime(field(&record, "datetime")?)?.date().to_string();
        let index = match users.iter().position(|u| u.key == key) {
            Some(i) => i,
            None => {
                // PHP converts canonical integer array keys to integers in users_processed.
                let id = key.parse::<i64>().ok().filter(|id| id.to_string() == key).map_or_else(|| json!(key), |id| json!(id));
                users.push(User {key: key.clone(), id, days: Vec::new()});
                users.len() - 1
            }
        };
        let days = &mut users[index].days;
        let day = match days.iter().position(|d| d.date == date) {
            Some(i) => i,
            None => {days.push(Day {date, records: Vec::new()}); days.len() - 1}
        };
        days[day].records.push(record);
    }
    for user in &mut users {
        for day in &mut user.days {
            // Stable raw string ordering matches PHP strcmp/usort, including ties.
            day.records.sort_by_key(|r| scalar(&r["datetime"]));
        }
    }
    Ok(users)
}

pub async fn save(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let result = match parameters(&body) {
        Ok(records) => process(&pool, records).await,
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(result) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([result]))),
        Err(error) => {
            tracing::error!(%error, "employee attendance sync failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}

async fn process(pool: &MySqlPool, records: Vec<Value>) -> Result<Value, Error> {
    let start = Instant::now();
    let mut saved = 0;
    let mut duplicates = 0;
    let mut invalid = 0;
    let mut users_processed = Vec::new();
    let mut processing_details = Map::new();
    for user in group(records)? {
        let mut details = Map::new();
        for day in user.days {
            let mut lookup: HashSet<String> = repository::existing(pool, &user.key, &day.date).await?.into_iter().collect();
            let (mut ds, mut dd, mut di) = (0, 0, 0);
            let mut processed = Vec::new();
            for mut record in day.records {
                let key = record_key(&record)?;
                if lookup.contains(&key) {dd += 1; continue;}
                let reason = repository::reason(pool, &user.key, &day.date, &record).await;
                record["status_id"] = json!(if reason.is_some() {3} else {1});
                record["generated_reason"] = json!(reason);
                repository::save_record(pool, &record, datetime(field(&record, "datetime")?)?).await?;
                if record["status_id"] == 1 {
                    ds += 1;
                    repository::recalculate(pool, &user.key, &day.date).await?;
                } else {di += 1;}
                processed.push(record);
                lookup.insert(key);
            }
            saved += ds; duplicates += dd; invalid += di;
            details.insert(day.date, json!({"saved_count":ds,"duplicates_filtered":dd,"invalid_records":di,"processed_records":processed}));
        }
        users_processed.push(user.id);
        processing_details.insert(user.key, Value::Object(details));
    }
    Ok(json!({"saved_count":saved,"invalid_records":invalid,"duplicates_filtered":duplicates,
        "users_processed":users_processed,"processing_details":processing_details,
        "duration_seconds":(start.elapsed().as_secs_f64()*1000.0).round()/1000.0,"success":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(user: i64, time: &str, traffic: i64) -> Value {
        json!({"user_id":user,"device_id":200,"access_type_id":4,"latitude":"28.0","longitude":"-80.0",
            "datetime":time,"traffic_type_id":traffic,"attendance_type":"ROUTE"})
    }
    #[test]
    fn matches_cloud_first_record_validation_and_grouping() {
        assert_eq!(parameters(&json!({})).unwrap_err(), "Invalid Json Header");
        for p in [json!([]), json!({}), json!([null])] {
            assert_eq!(parameters(&json!({"ReaxiumParameters":{"EmployeeAttendance":p}})).unwrap_err(),"Missing or invalid parameter: 0");
        }
        let first = event(10,"2026-01-15 17:00:00",2);
        let mut missing = first.clone(); missing.as_object_mut().unwrap().remove("device_id");
        assert_eq!(parameters(&json!({"ReaxiumParameters":{"EmployeeAttendance":[missing]}})).unwrap_err(),"Missing parameter: device_id");
        // The second record is not checked by Cloud's nested validator.
        assert!(parameters(&json!({"ReaxiumParameters":{"EmployeeAttendance":[first.clone(),{"user_id":11}]}})).is_ok());
        let groups = group(vec![first, event(11,"2026-01-16 08:00:00",1), event(10,"2026-01-15 08:00:00",1), event(10,"2026-01-14 08:00:00",1)]).unwrap();
        assert_eq!(groups[0].id,10);
        assert_eq!(groups[1].id,11);
        assert_eq!(groups[0].days[0].date,"2026-01-15");
        assert_eq!(groups[0].days[0].records[0]["traffic_type_id"],1);
        assert_eq!(groups[0].days[1].date,"2026-01-14");
        assert_eq!(datetime(&json!("not a date")).unwrap().to_string(),"1970-01-01 00:00:00");
    }
    #[tokio::test]
    async fn raw_json_validation_and_bearer_protection_on_all_aliases() {
        use axum::{body::Body, http::{Request,StatusCode}, routing::post, Router};
        use tower::ServiceExt;
        use http_body_util::BodyExt;
        let pool = sqlx::mysql::MySqlPoolOptions::new().connect_lazy("mysql://unused:unused@127.0.0.1:1/unused").unwrap();
        for path in ["/EmployeeAttendance/save","/employee_attendance/EmployeeAttendance/save","/school_bus_cloud/EmployeeAttendance/save","/school_bus_cloud/employee_attendance/EmployeeAttendance/save"] {
            let response = crate::router(crate::telemetry::Metrics::new().unwrap()).oneshot(Request::post(path).body(Body::from("{}")).unwrap()).await.unwrap();
            assert_eq!(response.status(),StatusCode::UNAUTHORIZED);
            let app = Router::new().route(path, post(save)).layer(Extension(pool.clone())).layer(Extension(crate::auth_sessions::Identity {user_id:1,session_id:"test".into()}));
            for (body,message) in [("not json","Invalid Json Header"),(r#"{"ReaxiumParameters":{"EmployeeAttendance":[]}}"#,"Missing or invalid parameter: 0")] {
                let response = app.clone().oneshot(Request::post(path).header("content-type","application/x-www-form-urlencoded").body(Body::from(body)).unwrap()).await.unwrap();
                assert_eq!(response.status(),StatusCode::OK);
                let body:Value=serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
                assert_eq!(body,reply(json!(3),message,json!([])));
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires dedicated empty EMPLOYEE_ATTENDANCE_TEST_DATABASE_URL"]
    async fn mysql_sequences_duplicates_overlap_partial_failures_and_legacy_save_failure() {
        let pool=MySqlPool::connect(&std::env::var("EMPLOYEE_ATTENDANCE_TEST_DATABASE_URL").unwrap()).await.unwrap();
        let name:String=sqlx::query_scalar("SELECT DATABASE()").fetch_one(&pool).await.unwrap();
        assert_eq!(name,"employee_attendance_test","only use the disposable test schema");
        sqlx::raw_sql(include_str!("../../tests/fixtures/employee_attendance.sql")).execute(&pool).await.unwrap();
        let e=|user,time,traffic| event(user,&format!("2026-01-15 {time}"),traffic);
        let result=process(&pool,vec![e(10,"17:00:00",2),e(10,"08:00:00",1),e(10,"09:00:00",1),e(10,"08:00:00",1),e(11,"08:00:00",2)]).await.unwrap();
        assert_eq!(result["saved_count"],2); assert_eq!(result["duplicates_filtered"],1); assert_eq!(result["invalid_records"],2);
        assert_eq!(result["users_processed"],json!([10,11]));
        let records=&result["processing_details"]["10"]["2026-01-15"]["processed_records"];
        assert_eq!(records[1]["generated_reason"],"Duplicate Clock In - Previous Clock In without Clock Out");
        assert_eq!(records[2]["datetime"],"2026-01-15 17:00:00");
        let business:i64=sqlx::query_scalar("SELECT business_id FROM employee_attendance WHERE user_id=10 LIMIT 1").fetch_one(&pool).await.unwrap();assert_eq!(business,7);
        let blocks:i64=sqlx::query_scalar("SELECT COUNT(*) FROM employee_attendance_block_time WHERE user_id=10").fetch_one(&pool).await.unwrap(); assert_eq!(blocks,1);
        let result=process(&pool,vec![e(10,"08:00:00",1),e(10,"09:00:00",1),e(11,"08:00:00",2)]).await.unwrap();
        assert_eq!(result["duplicates_filtered"],1); // Persisted invalid records are deliberately not deduplicated.
        assert_eq!(result["invalid_records"],1); // 09:00 becomes a valid pending IN on replay.
        assert_eq!(result["saved_count"],1);
        process(&pool,vec![e(12,"10:00:00",1),e(12,"12:00:00",2)]).await.unwrap();
        let overlap=process(&pool,vec![e(12,"08:00:00",1),e(12,"13:00:00",2)]).await.unwrap();
        assert_eq!(overlap["saved_count"],1); assert_eq!(overlap["invalid_records"],1);
        assert_eq!(overlap["processing_details"]["12"]["2026-01-15"]["processed_records"][1]["generated_reason"],"Clock Out would cause overlap with existing block");
        let mut missing=e(13,"09:00:00",2);missing.as_object_mut().unwrap().remove("attendance_type");
        assert!(process(&pool,vec![e(13,"08:00:00",1),missing]).await.unwrap_err().to_string().contains("attendance_type"));
        let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM employee_attendance WHERE user_id=13").fetch_one(&pool).await.unwrap();assert_eq!(count,1,"no batch rollback in Cloud");
        // Unknown traffic types are accepted; inactive/missing user business falls back to 1.
        let unknown=process(&pool,vec![e(14,"08:00:00",99)]).await.unwrap();assert_eq!(unknown["saved_count"],1);
        let business:i64=sqlx::query_scalar("SELECT business_id FROM employee_attendance WHERE user_id=14").fetch_one(&pool).await.unwrap();assert_eq!(business,1);
        // Preserve Cloud DAO's false return (ignored by the caller), rather than silently changing its contract.
        sqlx::raw_sql("CREATE TRIGGER fail_attendance BEFORE INSERT ON employee_attendance FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='forced save failure'").execute(&pool).await.unwrap();
        let result=process(&pool,vec![e(15,"08:00:00",1)]).await.unwrap();assert_eq!(result["saved_count"],1);
        let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM employee_attendance WHERE user_id=15").fetch_one(&pool).await.unwrap();assert_eq!(count,0);
        sqlx::raw_sql("DROP TRIGGER fail_attendance").execute(&pool).await.unwrap();
        sqlx::raw_sql("DROP PROCEDURE sp_recalculate_attendance_blocks").execute(&pool).await.unwrap();
        assert!(process(&pool,vec![e(16,"08:00:00",1)]).await.is_err());
        let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM employee_attendance WHERE user_id=16").fetch_one(&pool).await.unwrap();assert_eq!(count,1,"recalculation failure does not undo insert");
    }
}
