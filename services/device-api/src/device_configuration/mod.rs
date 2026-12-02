//! Cloud device configuration APIs, preserving their distinct update/read ordering.
use crate::device_sync::{legacy_row, reply, scalar, validate_named_fields};
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn request(body: &Value) -> Result<&Value, Value> {
    // Cloud validates into $service but checks the unchanged $response, whose
    // empty code is treated as zero. Any validation failure leaves object=[],
    // and the device component then raises "Undefined index: device_id".
    // Preserve this externally visible behavior, not an unrequested bug fix.
    validate_named_fields(body, "ReaXiumDevice", &["device_id", "device_imei"])
        .map_err(|_| reply(json!(3), "Undefined index: device_id", json!([])))
}

pub async fn download(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    // Cloud reads php://input without requiring a JSON Content-Type.
    let body = body
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let parameters = match request(&body) {
        Ok(parameters) => parameters,
        Err(response) => return Json(response),
    };
    match configure(&pool, parameters).await {
        Ok(device) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([device]))),
        Err(error) => {
            // Device records and IMEIs need not be included in logs.
            tracing::error!(%error, "device configuration download failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}

// This endpoint checks the actual validation result, unlike the older download.
fn imei_request(body: &Value) -> Result<&Value, Value> {
    validate_named_fields(body, "Device", &["device_imei"]).map_err(|error| {
        reply(
            json!(3),
            error["ReaxiumResponse"]["message"]
                .as_str()
                .unwrap_or("Invalid Json Header"),
            json!([]),
        )
    })
}

pub async fn config(
    _identity: Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    let parameters = match imei_request(&body) {
        Ok(parameters) => parameters,
        Err(response) => return Json(response),
    };
    match configure_by_imei(&pool, parameters).await {
        Ok(device) => Json(reply(json!(0), "SUCCESSFUL REQUEST", json!([device]))),
        Err(error) => {
            tracing::error!(%error, "IMEI device configuration failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}

async fn configure_by_imei(pool: &MySqlPool, parameters: &Value) -> Result<Value, Error> {
    // IMEI-only lookup; no configured=0, device-ID, business, or caller-role filter.
    let row =
        sqlx::query("SELECT * FROM reaxium_device WHERE device_serial=? AND status_id=1 LIMIT 1")
            .bind(scalar(&parameters["device_imei"]))
            .fetch_optional(pool)
            .await?
            .ok_or("Invalid Data")?;
    let mut device = legacy_row(row)?;
    // Cloud loads settings BEFORE updating and returns this original snapshot.
    device["device_settings"] = settings(pool).await?;
    sqlx::query("UPDATE reaxium_device SET configured=1 WHERE device_id=?")
        .bind(scalar(&device["device_id"]))
        .execute(pool)
        .await?;
    // No transaction, affected-row check, or post-update re-read.
    Ok(device)
}

async fn configure(pool: &MySqlPool, parameters: &Value) -> Result<Value, Error> {
    let id = scalar(&parameters["device_id"]);
    let imei = scalar(&parameters["device_imei"]);
    let allowed: Option<i32> = sqlx::query_scalar("SELECT 1 FROM reaxium_device WHERE device_id=? AND device_serial=? AND status_id=1 LIMIT 1")
        .bind(&id).bind(&imei).fetch_optional(pool).await?;
    if allowed.is_none() {
        return Err("Device is not allowed to be configured".into());
    }
    // Deliberately no transaction, no configured=0 precondition, and no
    // affected-row check. Cloud commits this before reading settings.
    sqlx::query("UPDATE reaxium_device SET configured=1 WHERE device_id=? AND device_serial=?")
        .bind(&id)
        .bind(&imei)
        .execute(pool)
        .await?;
    // Cloud re-reads by ID alone, not by status/serial/configured flag.
    let device = sqlx::query("SELECT * FROM reaxium_device WHERE device_id=? LIMIT 1")
        .bind(&id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| format!("No device found by device id: {id}"))?;
    let mut device = legacy_row(device)?;
    device["device_settings"] = settings(pool).await?;
    Ok(device)
}

async fn settings(pool: &MySqlPool) -> Result<Value, Error> {
    // Both Cloud controllers hardcode business 1, not the device's business.
    let settings = sqlx::query(
        "SELECT setting_name,setting_value FROM device_settings_by_business WHERE business_id=1",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(legacy_row)
    .collect::<Result<Vec<_>, _>>()?;
    if settings.is_empty() {
        return Err("Device without settings, cant be configured properly".into());
    }
    Ok(json!(settings))
}

#[cfg(test)]
mod imei_tests;
#[cfg(test)]
mod tests;
