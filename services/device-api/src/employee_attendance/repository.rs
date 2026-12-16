use super::{field, scalar, Error};
use chrono::NaiveDateTime;
use serde_json::Value;
use sqlx::{MySqlPool, Row};

pub(super) async fn existing(pool: &MySqlPool, user: &str, date: &str) -> Result<Vec<String>, Error> {
    let rows: Vec<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as("SELECT CAST(user_id AS CHAR),CAST(attendance_date AS CHAR),CAST(device_id AS CHAR) FROM employee_attendance WHERE user_id=? AND attendance_date>=? AND attendance_date<=? AND status_id=1 ORDER BY attendance_date")
        .bind(user).bind(format!("{date} 00:00:00")).bind(format!("{date} 23:59:59")).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(u,d,v)| format!("{}_{}_{}",u.unwrap_or_default(),d.unwrap_or_default(),v.unwrap_or_default())).collect())
}

async fn check_rules(pool: &MySqlPool, user: &str, date: &str, record: &Value) -> Result<Option<String>, Error> {
    // Same CTE as Cloud: any block referencing an IN removes it from the pending set.
    let pending = sqlx::query("WITH block_times AS (SELECT block_id,user_id,CAST(JSON_UNQUOTE(JSON_EXTRACT(metadata,'$.attendance_ids[0]')) AS UNSIGNED) AS in_id FROM employee_attendance_block_time WHERE attendance_date=? AND user_id=?) SELECT ea.employee_attendance_id,CAST(ea.attendance_date AS CHAR) AS attendance_date FROM employee_attendance ea LEFT JOIN block_times bt ON ea.user_id=bt.user_id AND ea.employee_attendance_id=bt.in_id WHERE DATE(ea.attendance_date)=? AND ea.user_id=? AND ea.status_id=1 AND ea.traffic_type_id=1 AND bt.block_id IS NULL ORDER BY ea.attendance_date ASC")
        .bind(date).bind(user).bind(date).bind(user).fetch_all(pool).await?;
    let traffic = crate::student_assignments::integer(field(record, "traffic_type_id")?);
    if traffic == 1 && !pending.is_empty() {
        return Ok(Some("Duplicate Clock In - Previous Clock In without Clock Out".into()));
    }
    if traffic == 2 {
        let Some(clock_in) = pending.first() else {return Ok(Some("Clock Out without pending Clock In".into()));};
        let start: String = clock_in.try_get("attendance_date")?;
        let end = scalar(field(record, "datetime")?);
        // Cloud passes a clock-in ID but no clock-out ID, so it excludes no block.
        let overlap: Result<Option<i32>, sqlx::Error> = sqlx::query_scalar("SELECT 1 FROM employee_attendance_block_time WHERE user_id=? AND attendance_date=? AND ((block_start<? AND block_end>?) OR (block_start<? AND block_end>?) OR (block_start>=? AND block_end<=?) OR (block_start<? AND block_end>?)) LIMIT 1")
            .bind(user).bind(date).bind(&start).bind(&start).bind(&end).bind(&end).bind(&start).bind(&end).bind(&start).bind(&end).fetch_optional(pool).await;
        match overlap {
            Ok(None) => (),
            Ok(Some(_)) | Err(_) => return Ok(Some("Clock Out would cause overlap with existing block".into())),
        }
    }
    Ok(None)
}
pub(super) async fn reason(pool: &MySqlPool, user: &str, date: &str, record: &Value) -> Option<String> {
    match check_rules(pool,user,date,record).await {
        Ok(reason) => reason,
        Err(error) => Some(format!("Business rules validation error: {error}")),
    }
}

pub(super) async fn save_record(pool: &MySqlPool, record: &Value, date: NaiveDateTime) -> Result<(), Error> {
    // Mapping errors propagate. Cloud's DAO catches database save failures and
    // returns false, which the saving logic ignores; preserve that legacy behavior.
    for name in ["user_id","device_id","access_type_id","traffic_type_id","attendance_type","datetime","latitude","longitude"] {field(record,name)?;}
    let business: Option<Option<i64>> = sqlx::query_scalar("SELECT CAST(business_id AS SIGNED) FROM users WHERE user_id=? AND status_id=1 LIMIT 1")
        .bind(scalar(&record["user_id"])).fetch_optional(pool).await.unwrap_or(None);
    let business = business.unwrap_or(Some(1));
    let mut query = sqlx::query("INSERT INTO employee_attendance(user_id,device_id,access_type_id,traffic_type_id,attendance_type,attendance_date,latitude,longitude,business_id,is_system_generated,generated_reason,status_id) VALUES(?,?,?,?,?,?,?,?,?,0,?,?)");
    for name in ["user_id","device_id","access_type_id","traffic_type_id","attendance_type"] {
        query = query.bind(if record[name].is_null() {None} else {Some(scalar(&record[name]))});
    }
    query = query.bind(date);
    for name in ["latitude","longitude"] {
        query = query.bind(if record[name].is_null() {None} else {Some(scalar(&record[name]))});
    }
    if let Err(error) = query.bind(business).bind(record["generated_reason"].as_str()).bind(record["status_id"].as_i64()).execute(pool).await {
        tracing::error!(%error,"employee attendance save returned false, matching Cloud DAO");
    }
    Ok(())
}
pub(super) async fn recalculate(pool: &MySqlPool, user: &str, date: &str) -> Result<(), Error> {
    sqlx::query("CALL sp_recalculate_attendance_blocks(?,?)").bind(user).bind(date).execute(pool).await?;
    Ok(())
}
