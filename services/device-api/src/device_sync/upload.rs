//! Offline event replay follows Cloud's batch boundaries, not live route/access handlers.
use super::{reply, scalar, validate_fields};
use crate::device_traffic::{Action, BeginRoute, VisionConfig};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use chrono::{NaiveDateTime, Utc};
use serde_json::{json, Value};
use sqlx::{MySqlConnection, MySqlPool, Row};
use std::sync::Arc;
type Error = Box<dyn std::error::Error + Send + Sync>;

pub async fn synchronize_access(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    Extension(vision): Extension<Arc<VisionConfig>>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body: Value = match body
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    {
        Some(value) => value,
        None => return Json(reply(json!(4), "Invalid Json Header", json!([]))),
    };
    let request = match validate_fields(&body, &[]) {
        Ok(request) => request,
        Err(response) => return Json(response),
    };
    match run(&pool, &vision, request).await {
        Ok(result) => Json(result),
        Err(error) => {
            tracing::error!(%error, "offline synchronization failed before batch processing");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}
fn field<'a>(item: &'a Value, key: &str) -> Result<&'a Value, Error> {
    // Cloud's legacy error handler suppresses offset reads on null/numeric/bool
    // values. Keep those as null; missing keys on actual records still fail.
    static NULL_OFFSET: Value = Value::Null;
    if matches!(item, Value::Null | Value::Number(_) | Value::Bool(_)) {
        return Ok(&NULL_OFFSET);
    }
    item.get(key)
        .ok_or_else(|| format!("Undefined index: {key}").into())
}
fn text(value: &Value) -> Option<String> {
    (!value.is_null()).then(|| scalar(value))
}
fn optional(item: &Value, key: &str) -> Option<String> {
    item.get(key).and_then(text)
}
fn number(value: &Value) -> f64 {
    match value {
        Value::Bool(true) => 1.0,
        Value::String(value) => value.trim().parse().unwrap_or(0.0),
        _ => value.as_f64().unwrap_or(0.0),
    }
}
fn date(value: &Value) -> Result<NaiveDateTime, Error> {
    if value.is_array() || value.is_object() {
        return Err("Unsupported operand types".into());
    }
    let numeric = if let Value::String(value) = value {
        use std::sync::OnceLock;
        static PREFIX: OnceLock<regex::Regex> = OnceLock::new();
        let prefix = PREFIX.get_or_init(|| {
            regex::Regex::new(r"^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?")
                .unwrap()
        });
        let numeric = prefix
            .find(value.trim_start())
            .ok_or("Unsupported operand types")?;
        numeric.as_str().parse::<f64>()?
    } else {
        number(value)
    };
    let seconds = numeric / 1000.0;
    if !seconds.is_finite() {
        return Err("Invalid access timestamp".into());
    }
    Ok(chrono::DateTime::<Utc>::from_timestamp(seconds as i64, 0)
        .ok_or("Invalid access timestamp")?
        .with_timezone(&chrono_tz::America::New_York)
        .naive_local())
}
fn items(value: &Value) -> Result<Vec<&Value>, Error> {
    match value {
        Value::Array(values) => Ok(values.iter().collect()),
        Value::Object(values) => Ok(values.values().collect()),
        _ => Err("Invalid argument supplied for foreach()".into()),
    }
}
pub(super) async fn run(
    pool: &MySqlPool,
    vision: &VisionConfig,
    request: &Value,
) -> Result<Value, Error> {
    // Cloud has no required-parameter list here; a missing key is a code-3 error.
    let device = field(request, "device_id")?;
    let configured: Option<Option<i64>> = sqlx::query_scalar("SELECT CAST(configured AS SIGNED) FROM reaxium_device WHERE device_id=? AND status_id=1 LIMIT 1")
        .bind(text(device)).fetch_optional(pool).await?;
    match configured {
        None => return Err("Device no found".into()),
        Some(Some(1)) => (),
        _ => return Err("Device id not configured in a device".into()),
    }
    let mut results = Vec::new();
    for (name, label) in [
        ("accessBulkObject", "users_access"),
        ("anonymousAccessBulkObject", "anonymous_access"),
        ("deviceTrafficBulkObject", "device_traffic"),
    ] {
        let Some(batch) = request.get(name).filter(|batch| !batch.is_null()) else {
            continue;
        };
        let result = match name {
            "accessBulkObject" => passenger_batch(pool, batch).await,
            "anonymousAccessBulkObject" => anonymous_batch(pool, batch).await,
            _ => traffic_batch(pool, vision, batch, device).await,
        };
        let status = match result {
            Ok(()) => "successful",
            Err(error) => {
                tracing::error!(bulk_name=label,%error,"offline synchronization batch failed");
                "fail"
            }
        };
        results.push(json!({"bulk_name":label,"bulk_status":status}));
    }
    Ok(reply(
        json!(0),
        &format!(
            "Device data backup synchronized successfully for the device id: {}",
            scalar(device)
        ),
        json!(results),
    ))
}
async fn stamp(
    connection: &mut MySqlConnection,
    distance: Option<&str>,
    stop: Option<&str>,
) -> Result<(Option<String>, Option<String>), Error> {
    let id = distance
        .filter(|id| id.parse::<i64>().unwrap_or(0) > 0)
        .or_else(|| stop.filter(|id| id.parse::<i64>().unwrap_or(0) > 0));
    let Some(id) = id else {
        return Ok((None, None));
    };
    let row = sqlx::query("SELECT CAST(stop_number AS CHAR) AS stop_number,stop_name FROM stops WHERE id_stop=? LIMIT 1")
        .bind(id).fetch_optional(connection).await?;
    match row {
        Some(row) => Ok((row.try_get("stop_number")?, row.try_get("stop_name")?)),
        None => Ok((None, None)),
    }
}
async fn passenger_batch(pool: &MySqlPool, batch: &Value) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    for item in items(batch)? {
        let user = text(field(item, "userId")?);
        let device = text(field(item, "deviceId")?);
        let traffic_type = match field(item, "accessType")?.as_str() {
            Some("IN") => Some(1i32),
            Some("OUT") => Some(2),
            _ => None,
        };
        let timestamp = date(field(item, "accessDate")?)?;
        let access_type = match field(item, "userAccessType")?.as_str() {
            Some("BIOMETRIC") => Some(2i32),
            Some("RFID") => Some(3),
            Some("DocumentID") => Some(4),
            _ => None,
        };
        let trace = text(field(item, "traceId")?);
        // No status/device membership filters: these are exactly Cloud's lookup conditions.
        let access: Option<i64> = sqlx::query_scalar("SELECT CAST(user_access_data_id AS SIGNED) FROM user_access_data WHERE user_id=? AND access_type_id=? LIMIT 1")
            .bind(&user).bind(access_type).fetch_optional(&mut *tx).await?;
        let Some(access) = access else {
            continue;
        };
        let duplicate: Option<i64> = sqlx::query_scalar("SELECT CAST(traffic_id AS SIGNED) FROM traffic WHERE user_id=? AND datetime=? AND trace_id=? AND traffic_type_id=? LIMIT 1")
            .bind(&user).bind(timestamp).bind(&trace).bind(traffic_type).fetch_optional(&mut *tx).await?;
        if duplicate.is_some() {
            continue;
        }
        let stop = optional(item, "stop_id");
        let distance = optional(item, "stop_id_by_distance");
        let (stop_number, stop_name) = stamp(&mut tx, distance.as_deref(), stop.as_deref()).await?;
        sqlx::query("INSERT INTO traffic(traffic_type_id,user_id,access_id,device_id,datetime,traffic_info,trace_id,id_route,id_stop,id_stop_by_distance,bus_info,latitude,longitude,access_situation_id,stop_number,stop_name) VALUES(?,?,?,?,?,'',?,?,?,?,?,?,?,?,?,?)")
            .bind(traffic_type).bind(&user).bind(access).bind(device).bind(timestamp).bind(trace)
            .bind(optional(item,"route_id")).bind(stop).bind(distance)
            .bind(optional(item,"bus_info").unwrap_or_else(||"Not Assigned".into()))
            .bind(optional(item,"latitude")).bind(optional(item,"longitude"))
            .bind(optional(item,"accessSituationId").unwrap_or_else(||"1".into()))
            .bind(stop_number).bind(stop_name).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
async fn anonymous_batch(pool: &MySqlPool, batch: &Value) -> Result<(), Error> {
    // A bad batch container fails the batch; bad individual records are swallowed.
    for item in items(batch)? {
        if let Err(error) = anonymous_item(pool, item).await {
            tracing::warn!(%error,"offline anonymous access record skipped");
        }
    }
    Ok(())
}
async fn anonymous_item(pool: &MySqlPool, item: &Value) -> Result<(), Error> {
    let mut connection = pool.acquire().await?;
    let route = text(field(item, "routeId")?);
    let assigned_bus: Option<Option<String>> = sqlx::query_scalar("SELECT CAST(b.bus_number AS CHAR) FROM bus_routes_relationship br LEFT JOIN bus b ON b.bus_id=br.bus_id WHERE br.id_route=? ORDER BY br.last_update DESC LIMIT 1")
        .bind(&route).fetch_optional(&mut *connection).await?;
    let local_id = text(field(item, "anonymousAccessID")?);
    let device = text(field(item, "deviceId")?);
    let stop = text(field(item, "stopId")?);
    let (stop_number, stop_name) = stamp(&mut connection, None, stop.as_deref()).await?;
    let rfid = text(field(item, "rfidNumber")?);
    let traffic_type = text(field(item, "trafficType")?);
    let trace = text(field(item, "traceId")?);
    let bus = text(field(item, "busInfo")?);
    let timestamp = date(field(item, "accessDate")?)?;
    sqlx::query("INSERT INTO anonymous_student_access(anonymous_job_access_id,device_id,id_route,id_stop,stop_number,stop_name,rfid_number,traffic_type_id,latitude,longitude,trace_id,bus_info,assigned_bus,access_datetime) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)")
        .bind(local_id).bind(device).bind(route).bind(stop).bind(stop_number).bind(stop_name).bind(rfid).bind(traffic_type)
        .bind(optional(item,"latitude").unwrap_or_else(||"0".into())).bind(optional(item,"longitude").unwrap_or_else(||"0".into()))
        .bind(trace).bind(bus).bind(assigned_bus.flatten()).bind(timestamp).execute(&mut *connection).await?;
    Ok(())
}
async fn traffic_batch(
    pool: &MySqlPool,
    vision: &VisionConfig,
    batch: &Value,
    device: &Value,
) -> Result<(), Error> {
    let records = items(batch)?;
    if records.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    for item in records {
        let job = text(field(item, "jobRecordId")?);
        let previous: Option<i64> = sqlx::query_scalar("SELECT CAST(device_traffic_id AS SIGNED) FROM device_traffic WHERE job_record_id=? LIMIT 1")
            .bind(&job).fetch_optional(&mut *tx).await?;
        if previous.is_some() {
            continue;
        }
        let trace = text(field(item, "traceId")?);
        let received_type = field(item, "trafficTypeId")?;
        let previous = sqlx::query(
            "SELECT * FROM device_traffic WHERE trace_id=? AND traffic_type_id=? LIMIT 1",
        )
        .bind(&trace)
        .bind(text(received_type))
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(previous) = previous {
            match number(received_type) as i64 {
                3 | 4 | 14 => continue,
                5 | 15 | 16 => {
                    // Preserve Cloud's stop_id property lookup (not id_stop).
                    // On the normal schema that property is absent and reads as null.
                    let stored: Option<i64> = previous.try_get("stop_id").unwrap_or(None);
                    let incoming = field(item, "stopId")?;
                    if stored
                        .map(|id| id == number(incoming) as i64)
                        .unwrap_or_else(|| match incoming {
                            Value::Null | Value::Bool(false) => true,
                            Value::Number(n) => n.as_f64() == Some(0.0),
                            Value::String(s) => s.is_empty(),
                            Value::Array(a) => a.is_empty(),
                            _ => false,
                        })
                    {
                        continue;
                    }
                }
                _ => (),
            }
        }
        let user = text(field(item, "userId")?);
        let route = text(field(item, "routeId")?);
        let stop = text(field(item, "stopId")?);
        let (stop_number, stop_name) = stamp(&mut tx, None, stop.as_deref()).await?;
        let traffic_type = optional(item, "trafficTypeId").unwrap_or_else(|| "1".into());
        let bus = text(field(item, "busInfo")?);
        let latitude = optional(item, "latitude").unwrap_or_else(|| "0.0".into());
        let longitude = optional(item, "longitude").unwrap_or_else(|| "0.0".into());
        let timestamp = date(field(item, "deviceTrafficDate")?)?;
        sqlx::query("INSERT INTO device_traffic(trace_id,user_id,id_route,traffic_situation_id,id_stop,stop_number,stop_name,traffic_type_id,bus_info,latitude,longitude,device_id,job_record_id,traffic_date) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)")
            .bind(&trace).bind(&user).bind(&route).bind(optional(item,"traffic_situation_id").unwrap_or_else(||"1".into()))
            .bind(&stop).bind(stop_number).bind(stop_name).bind(&traffic_type).bind(&bus).bind(&latitude).bind(&longitude)
            .bind(text(device)).bind(job).bind(timestamp).execute(&mut *tx).await?;
        let action = match traffic_type.parse::<i64>().unwrap_or(0) {
            3 => Some(Action::Begin),
            4 => Some(Action::End),
            14 => Some(Action::Interrupt),
            _ => None,
        };
        if let Some(action) = action {
            let packet = BeginRoute {
                device_id: number(device) as i64,
                stop_id: stop.as_deref().unwrap_or("0").parse().unwrap_or(0),
                route_id: route.as_deref().unwrap_or("0").parse().unwrap_or(0),
                driver_id: user.as_deref().unwrap_or("0").parse().unwrap_or(0),
                trace_id: trace.unwrap_or_default(),
                latitude: latitude.parse().unwrap_or(0.0),
                longitude: longitude.parse().unwrap_or(0.0),
                bus_info: bus.unwrap_or_default(),
                traffic_date: timestamp.format("%Y-%m-%d %H:%M:%S").to_string(),
                traffic_situation_id: None,
                traffic_type_id: None,
                alert_message: None,
                users_in_track: None,
            };
            if let Err(error) =
                crate::device_traffic::dispatch_offline(&mut tx, vision, &packet, action).await
            {
                tracing::warn!(%error,"offline Vision delivery failed after saving; batch continues");
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
#[path = "upload_tests.rs"]
mod tests;
