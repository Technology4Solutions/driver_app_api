//! Business-only authorization: no fixed driver/device or route assignment.
use serde_json::Value;
use sqlx::{MySql, MySqlPool, QueryBuilder};
use std::collections::BTreeSet;

#[derive(Default, Debug)]
struct Targets {
    devices: BTreeSet<i64>,
    serials: BTreeSet<String>,
    businesses: BTreeSet<i64>,
}
fn positive(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|id| *id > 0)
}
fn targets(body: &Value) -> Option<Targets> {
    let mut result = Targets::default();
    let mut pending = vec![body.get("ReaxiumParameters").unwrap_or(&Value::Null)];
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(items) => pending.extend(items),
            Value::Object(fields) => for (key, value) in fields {
                if value.is_null() { continue; }
                match key.as_str() {
                    "device_id" | "deviceId" => { result.devices.insert(positive(value)?); }
                    "business_id" | "businessId" => { result.businesses.insert(positive(value)?); }
                    "device_imei" | "device_serial" => {
                        let serial = value.as_str().filter(|s| !s.trim().is_empty())?;
                        result.serials.insert(serial.to_owned());
                    }
                    _ => pending.push(value),
                }
            },
            _ => (),
        }
    }
    Some(result)
}

pub(crate) async fn allowed(pool: &MySqlPool, user_id: i64, body: &Value) -> Result<bool, sqlx::Error> {
    allowed_for_request(pool, user_id, body, false).await
}

// Linked schools are valid student-association scopes, not permission to use
// another company's devices. Callers must opt in only for student services.
pub(crate) async fn allowed_for_request(pool: &MySqlPool, user_id: i64, body: &Value, linked_schools: bool) -> Result<bool, sqlx::Error> {
    let Some(targets) = targets(body) else { return Ok(false); };
    if targets.devices.is_empty() && targets.serials.is_empty() && targets.businesses.is_empty() {
        return Ok(true);
    }
    let business: Option<i64> = sqlx::query_scalar(
        "SELECT CAST(business_id AS SIGNED) FROM users WHERE user_id=? AND business_id>0"
    ).bind(user_id).fetch_optional(pool).await?;
    let Some(business) = business else { return Ok(false); };
    let foreign: Vec<i64> = targets.businesses.iter().copied().filter(|id| *id != business).collect();
    if !foreign.is_empty() {
        if !linked_schools { return Ok(false); }
        let schools: Vec<i64> = sqlx::query_scalar(
            "SELECT CAST(business_id_worker AS SIGNED) FROM business_relationship WHERE business_id_owner=?"
        ).bind(business).fetch_all(pool).await?;
        if foreign.iter().any(|id| !schools.contains(id)) { return Ok(false); }
    }
    // Chunk large offline batches to stay below MySQL's prepared parameter limit.
    let devices: Vec<_> = targets.devices.into_iter().collect();
    for chunk in devices.chunks(500) {
        let mut sql = QueryBuilder::<MySql>::new("SELECT COUNT(DISTINCT device_id) FROM device_business WHERE business_id=");
        sql.push_bind(business).push(" AND device_id IN (");
        let mut ids = sql.separated(",");
        for id in chunk { ids.push_bind(*id); }
        ids.push_unseparated(")");
        let count: i64 = sql.build_query_scalar().fetch_one(pool).await?;
        if count != chunk.len() as i64 { return Ok(false); }
    }
    let serials: Vec<_> = targets.serials.into_iter().collect();
    for chunk in serials.chunks(500) {
        let mut sql = QueryBuilder::<MySql>::new("SELECT DISTINCT d.device_serial FROM reaxium_device d INNER JOIN device_business db ON db.device_id=d.device_id WHERE db.business_id=");
        sql.push_bind(business).push(" AND d.device_serial IN (");
        let mut ids = sql.separated(",");
        for serial in chunk { ids.push_bind(serial); }
        ids.push_unseparated(")");
        let found: Vec<String> = sql.build_query_scalar().fetch_all(pool).await?;
        if chunk.iter().any(|serial| !found.contains(serial)) { return Ok(false); }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn collects_every_device_in_nested_offline_batches_and_aliases() {
        let found = targets(&json!({"ReaxiumParameters":{"ReaxiumDevice":{
            "device_id":"935", "business_id":"7", "device_imei":"SERIAL",
            "accessBulkObject":[{"deviceId":936,"userId":55},{"deviceId":935}],
            "deviceTrafficBulkObject":{"entry":{"device_id":937}}
        }}})).unwrap();
        assert_eq!(found.devices, BTreeSet::from([935,936,937]));
        assert_eq!(found.businesses, BTreeSet::from([7]));
        assert_eq!(found.serials, BTreeSet::from(["SERIAL".into()]));
    }
    #[test]
    fn rejects_unusable_targets_and_ignores_user_identity_and_signed_metadata() {
        for id in [json!(true),json!(-1),json!(0),json!("935x"),json!({"id":935})] {
            assert!(targets(&json!({"ReaxiumParameters":{"Device":{"device_id":id}}})).is_none());
        }
        let found = targets(&json!({"_driver_api_auth":"signed", "ReaxiumParameters":{
            "EmployeeAttendance":[{"user_id":999,"driver_id":888,"business_id":null}]
        }})).unwrap();
        assert!(found.devices.is_empty() && found.businesses.is_empty());
    }
}
