//! Query order and non-transactional writes intentionally follow SynchroController.
use super::scalar;
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use serde_json::{json, Map, Value};
use sqlx::{mysql::MySqlRow, Column, MySqlPool, Row, TypeInfo, ValueRef};
type Error = Box<dyn std::error::Error + Send + Sync>;

// Preserve Cake's numeric/null/date values rather than stringifying every column.
pub(crate) fn object(row: MySqlRow) -> Result<Value, Error> {
    let mut fields = Map::new();
    for (i, column) in row.columns().iter().enumerate() {
        let raw = row.try_get_raw(i)?;
        let value = if raw.is_null() {
            Value::Null
        } else {
            match column.type_info().name() {
                "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" => {
                    json!(row.try_get::<i64, _>(i)?)
                }
                "TINYINT UNSIGNED" | "SMALLINT UNSIGNED" | "MEDIUMINT UNSIGNED"
                | "INT UNSIGNED" | "BIGINT UNSIGNED" => json!(row.try_get::<u64, _>(i)?),
                "BOOLEAN" => json!(row.try_get::<bool, _>(i)?),
                "FLOAT" => json!(row.try_get::<f32, _>(i)?),
                "DOUBLE" => json!(row.try_get::<f64, _>(i)?),
                "DECIMAL" => json!(row.try_get::<sqlx::types::BigDecimal, _>(i)?.to_string()),
                "DATE" => json!(format!(
                    "{}T00:00:00+00:00",
                    row.try_get::<NaiveDate, _>(i)?
                )),
                // SQLx NaiveDateTime rejects TIMESTAMP. UTC DateTime accepts
                // both MySQL temporal types without changing the JSON format.
                "DATETIME" | "TIMESTAMP" => json!(format!(
                    "{}+00:00",
                    row.try_get::<DateTime<Utc>, _>(i)?
                        .format("%Y-%m-%dT%H:%M:%S")
                )),
                "TIME" => json!(row
                    .try_get::<NaiveTime, _>(i)?
                    .format("%H:%M:%S")
                    .to_string()),
                "JSON" => row.try_get::<Value, _>(i)?,
                // MySQL sets BINARY for text with binary collations (e.g.
                // latin1_bin). SQLx's String compatibility check rejects that
                // flag even though character_set_results transcodes text to
                // the connection's UTF-8. Skip only the type compatibility
                // check; String decoding still validates UTF-8 and fails on
                // genuinely invalid binary data rather than corrupting it.
                _ => json!(row.try_get_unchecked::<String, _>(i)?),
            }
        };
        // Manually joined aliases in Cake 4 are nested under their SQL alias,
        // whereas fields of the query's root table remain at the root.
        if let Some((alias, name)) = column.name().split_once("__") {
            fields.entry(alias.to_owned()).or_insert_with(|| json!({}))[name] = value;
        } else {
            fields.insert(column.name().to_owned(), value);
        }
    }
    Ok(Value::Object(fields))
}
async fn rows(pool: &MySqlPool, sql: &str, id: &str) -> Result<Vec<Value>, Error> {
    sqlx::query(sql)
        .bind(id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(object)
        .collect()
}
fn first(rows: Vec<Value>) -> Value {
    rows.into_iter().next().unwrap_or(Value::Null)
}

pub(super) async fn synchronize(pool: &MySqlPool, request: &Value) -> Result<Value, Error> {
    let id = scalar(&request["device_id"]);
    let device = first(
        rows(
            pool,
            "SELECT configured FROM reaxium_device WHERE device_id=? AND status_id=1",
            &id,
        )
        .await?,
    );
    if device.is_null() {
        return Err("Device no found".into());
    }
    let business = rows(
        pool,
        "SELECT business_id FROM device_business WHERE device_id=?",
        &id,
    )
    .await?;
    if business.is_empty() {
        return Err(format!("The device id: {id} do not have any business related with it").into());
    }
    if scalar(&device["configured"]) != "1" && device["configured"] != true {
        return Err("Device id not configured in a device".into());
    }
    sqlx::query("UPDATE reaxium_device SET device_token=? WHERE device_id=?")
        .bind(scalar(&request["device_token"]))
        .bind(&id)
        .execute(pool)
        .await?;
    let access = access(pool, &id, request.get("last_sync").filter(|v| !v.is_null())).await?;
    let routes = routes(pool, &id).await?;
    let bus = first(
        rows(
            pool,
            "SELECT bus_info FROM device_status WHERE device_id=?",
            &id,
        )
        .await?,
    )["bus_info"]
        .clone();
    let owner=first(rows(pool,"SELECT b.business_id,b.business_name,b.business_type_id,b.business_logo FROM device_business db INNER JOIN business b ON b.business_id=db.business_id WHERE db.device_id=? AND b.business_type_id=2",&id).await?);
    // These two helpers swallow their errors in Cloud; all other read failures propagate.
    let activities = activities(pool, &id).await.unwrap_or_else(|error| {
        tracing::warn!(%error,"optional sync activities unavailable");
        vec![]
    });
    let places=rows(pool,"SELECT p.* FROM places p INNER JOIN business_places bp ON bp.place_id=p.place_id WHERE bp.business_id IN (SELECT business_id FROM device_business WHERE device_id=?) GROUP BY p.place_id",&id).await.unwrap_or_else(|error|{tracing::warn!(%error,"optional sync places unavailable");vec![]});
    // Cloud re-reads the business links here, without a snapshot transaction.
    let businesses = rows(
        pool,
        "SELECT business_id FROM device_business WHERE device_id=?",
        &id,
    )
    .await?;
    if businesses.is_empty() {
        return Err(format!("The device id: {id} do not have any business related with it").into());
    }
    let mut dictionaries = vec![];
    for business in businesses {
        let entries=rows(pool,"SELECT d.* FROM dictionary_business db INNER JOIN dictionary d ON d.dictionary_id=db.dictionary_id WHERE db.business_id=?",&scalar(&business["business_id"])).await?;
        if !entries.is_empty() {
            dictionaries.push(json!({"business_id":business["business_id"],"dictionary":entries}));
        }
    }
    let sync_date = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    // Match updateSyncStatus: update all matching rows or insert if none exist.
    let exists = sqlx::query("SELECT device_id FROM device_status WHERE device_id=? LIMIT 1")
        .bind(&id)
        .fetch_optional(pool)
        .await?
        .is_some();
    let status_date = Utc::now()
        .with_timezone(&chrono_tz::America::New_York)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    if exists {
        sqlx::query("UPDATE device_status SET last_sync=?,last_status_update=? WHERE device_id=?")
            .bind(&sync_date)
            .bind(&status_date)
            .bind(&id)
            .execute(pool)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO device_status(device_id,last_sync,last_status_update) VALUES(?,?,?)",
        )
        .bind(&id)
        .bind(&sync_date)
        .bind(&status_date)
        .execute(pool)
        .await?;
    }
    // Deliberately after the status write, as in the original service.
    let seating = seating(pool, &bus).await?;
    Ok(
        json!({"deviceBusinessOwner":owner,"busNumberRelation":bus,"deviceAccessData":access,
        "deviceRoutesInfo":routes,"deviceConfigurations":{"sms_receptor_number":"+15617740413","sms_application_id_number":"SBLOCLW-P"},
        "seatingChart":seating,"dictionaries":dictionaries,"activities":activities,"places":places,"sync_date":sync_date}),
    )
}
async fn access(
    pool: &MySqlPool,
    id: &str,
    last_sync: Option<&Value>,
) -> Result<Vec<Value>, Error> {
    let mut sql=String::from("SELECT a.biometric_code,a.rfid_code,a.user_login_name,a.user_password,a.user_hash_password,a.document_id,a.last_update,a.pin_code,u.user_id AS Users__user_id,u.first_name AS Users__first_name,u.second_name AS Users__second_name,u.first_last_name AS Users__first_last_name,u.user_photo AS Users__user_photo,CAST(u.birthdate AS CHAR) AS Users__birthdate,CAST(u.last_update AS CHAR) AS Users__last_update,u.document_id AS Users__document_id,u.fingerprint AS Users__fingerprint,b.business_name AS Business__business_name,b.business_id AS Business__business_id,s.status_name AS Status__status_name,s.status_id AS Status__status_id,t.user_type_name AS UserType__user_type_name,t.user_type_id AS UserType__user_type_id,at.access_type_name AS AccessType__access_type_name,at.access_type_id AS AccessType__access_type_id FROM user_access_data a LEFT JOIN users u ON u.user_id=a.user_id LEFT JOIN business b ON b.business_id=u.business_id LEFT JOIN device_business db ON db.business_id=b.business_id LEFT JOIN access_type at ON at.access_type_id=a.access_type_id LEFT JOIN user_type t ON t.user_type_id=u.user_type_id LEFT JOIN status s ON s.status_id=u.status_id WHERE db.device_id=? AND at.access_type_id<>6 AND a.status_id=1 AND u.status_id=1 AND u.user_type_id IN(1,2,4,7)");
    if last_sync.is_some() {
        sql.push_str(" AND (u.last_update>=? OR a.last_update>=?)");
    }
    let mut query = sqlx::query(&sql).bind(id);
    if let Some(last) = last_sync {
        let last = scalar(last);
        query = query.bind(last.clone()).bind(last);
    }
    query
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(object)
        .collect()
}
async fn activities(pool: &MySqlPool, id: &str) -> Result<Vec<Value>, Error> {
    let mut activities=rows(pool,"SELECT a.activity_id,a.activity_name FROM activities a INNER JOIN business_activities ba ON ba.activity_id=a.activity_id WHERE ba.business_id IN(SELECT business_id FROM device_business WHERE device_id=?) GROUP BY a.activity_id",id).await?;
    for activity in &mut activities {
        activity["users"]=json!(rows(pool,"SELECT u.user_id FROM users u INNER JOIN activities_users au ON au.user_id=u.user_id WHERE au.activity_id=?",&scalar(&activity["activity_id"])).await?);
    }
    Ok(activities)
}
async fn routes(pool: &MySqlPool, id: &str) -> Result<Value, Error> {
    let mut routes=rows(pool,"SELECT r.id_route,r.route_number,r.route_type,r.route_name,r.route_address,r.overview_polyline,r.routes_stops_count,dr.start_date AS route_start_date,dr.end_date AS route_end_date FROM device_routes dr INNER JOIN routes r ON r.id_route=dr.id_route WHERE dr.device_id=? AND r.status_id=1 ORDER BY dr.start_date DESC",id).await?;
    if routes.is_empty() {
        return Ok(Value::Null);
    }
    for route in &mut routes {
        let id = scalar(&route["id_route"]);
        route["routes_group_association"]=json!(rows(pool,"SELECT g.group_name,g.group_description,rg.route_group_id FROM route_group_relationship rg INNER JOIN routes r ON r.id_route=rg.route_id INNER JOIN route_group g ON g.id_route_group=rg.route_group_id WHERE rg.route_id=? AND g.status_id=1",&id).await?);
        // Cloud emits one record per user, with an unspecified representative
        // credential/group when joins multiply rows. ANY_VALUE retains that
        // behavior without disabling ONLY_FULL_GROUP_BY or adding duplicates.
        let mut users=rows(pool,"SELECT ru.user_id,ANY_VALUE(ru.start_time) AS start_time,ANY_VALUE(ru.end_time) AS end_time,ANY_VALUE(u.first_name) AS first_name,ANY_VALUE(u.first_last_name) AS first_last_name,ANY_VALUE(u.document_id) AS document_id,ANY_VALUE(b.business_name) AS business_name,ANY_VALUE(a.rfid_code) AS rfid_code,ANY_VALUE(g.group_name) AS group_name FROM route_users ru INNER JOIN users u ON u.user_id=ru.user_id INNER JOIN business b ON b.business_id=u.business_id INNER JOIN user_access_data a ON a.user_id=u.user_id LEFT JOIN routes r ON r.id_route=ru.id_route LEFT JOIN route_group_relationship rg ON rg.route_id=r.id_route LEFT JOIN route_group g ON g.id_route_group=rg.route_group_id WHERE ru.id_route=? AND u.status_id=1 GROUP BY ru.user_id ORDER BY first_name ASC",&id).await?;
        // The PHP helper reads user_photo without selecting it, hence null.
        for user in &mut users {
            user["user_photo"] = Value::Null;
        }
        route["users"] = json!(users);
        let mut stops=rows(pool,"SELECT s.id_stop,s.stop_number,rs.order_stop AS stop_order,rs.stop_time,rs.stop_ratio,s.stop_name,s.stop_latitude,s.stop_longitude,s.stop_address,st.stop_type_id FROM routes_stops_relationship rs INNER JOIN stops s ON s.id_stop=rs.id_stop LEFT JOIN stop_type st ON st.stop_type_id=s.stop_type_id WHERE rs.id_route=?",&id).await?;
        for stop in &mut stops {
            let stop_id = scalar(&stop["id_stop"]);
            stop["business"]=first(rows(pool,"SELECT b.business_id,b.business_name FROM business_stops bs LEFT JOIN business b ON b.business_id=bs.business_id WHERE bs.id_stop=?",&stop_id).await?);
            let users=sqlx::query("SELECT DISTINCT su.user_id,su.start_time AS date_init,su.end_time AS date_end,su.in_out FROM stops_users su INNER JOIN users u ON u.user_id=su.user_id WHERE su.id_stop=? AND su.id_route=? AND u.status_id=1").bind(&stop_id).bind(&id).fetch_all(pool).await?.into_iter().map(object).collect::<Result<Vec<_>,_>>()?;
            stop["users"] = json!(users);
        }
        route["stops"] = json!(stops);
    }
    Ok(json!({"routes":routes}))
}
async fn seating(pool: &MySqlPool, bus: &Value) -> Result<Value, Error> {
    let bus = scalar(bus);
    let route_ids=rows(pool,"SELECT br.id_route FROM bus_routes_relationship br INNER JOIN bus b ON b.bus_id=br.bus_id WHERE b.bus_number=?",&bus).await?;
    let ids = route_ids
        .iter()
        .map(|r| scalar(&r["id_route"]))
        .collect::<Vec<_>>();
    let ids = if ids.is_empty() {
        "0".into()
    } else {
        ids.join(",")
    };
    // IDs come from database integer columns, never request interpolation.
    if !ids.split(',').all(|id| id.parse::<i64>().is_ok()) {
        return Err("Invalid seating route IDs".into());
    }
    let sql=format!("SELECT ? AS busNumber,sc.id_route AS routeId,sc.seat_number AS number,sc.seat_name AS name,sc.seat_column AS `column`,sc.seat_row AS `row`,sc.seat_status AS status,sc.assigned_date AS assignedDate,sc.last_update AS lastUpdate,u.user_id,u.first_name,u.first_last_name,u.document_id FROM seating_charts sc LEFT JOIN users u ON u.user_id=sc.user_id WHERE sc.id_route IN ({ids}) ORDER BY sc.id_route DESC");
    let mut seats = rows(pool, &sql, &bus).await?;
    for seat in &mut seats {
        // Cloud selects a numeric bus number as a SQL literal, not a quoted string.
        if let Ok(number) = bus.parse::<i64>() {
            seat["busNumber"] = json!(number);
        }
        if let Some(date) = seat["lastUpdate"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        {
            seat["lastUpdate"] = json!(date.format("%Y-%m-%d %H:%M:%S").to_string());
        }
        seat["assignedTo"] = if seat["user_id"].is_null() {
            Value::Null
        } else {
            json!({"user_id":seat["user_id"],"first_name":seat["first_name"],"first_last_name":seat["first_last_name"],"document_id":seat["document_id"]})
        };
        for name in ["user_id", "first_name", "first_last_name", "document_id"] {
            seat.as_object_mut().unwrap().remove(name);
        }
    }
    Ok(if seats.is_empty() {
        Value::Null
    } else {
        json!(seats)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires a dedicated disposable DEVICE_SYNC_TEST_DATABASE_URL schema"]
    async fn latin1_binary_collation_decodes_as_text_and_preserves_null() {
        let pool = MySqlPool::connect(&std::env::var("DEVICE_SYNC_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        sqlx::query("CREATE TEMPORARY TABLE sync_binary_text_fixture (invitation_code VARCHAR(255) CHARACTER SET latin1 COLLATE latin1_bin NULL)")
            .execute(&mut *connection).await.unwrap();
        sqlx::query("INSERT INTO sync_binary_text_fixture VALUES (?), (NULL)")
            .bind("Invitation-café-£")
            .execute(&mut *connection)
            .await
            .unwrap();
        let rows =
            sqlx::query("SELECT * FROM sync_binary_text_fixture ORDER BY invitation_code IS NULL")
                .fetch_all(&mut *connection)
                .await
                .unwrap();
        let decoded: Vec<Value> = rows.into_iter().map(|row| object(row).unwrap()).collect();
        assert_eq!(
            decoded,
            vec![
                json!({"invitation_code":"Invitation-café-£"}),
                json!({"invitation_code":null})
            ]
        );
    }

    #[tokio::test]
    #[ignore = "requires a dedicated disposable DEVICE_SYNC_TEST_DATABASE_URL schema"]
    async fn timestamp_and_datetime_decode_to_identical_utc_json() {
        let url =
            std::env::var("DEVICE_SYNC_TEST_DATABASE_URL").expect("dedicated sync test schema");
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        sqlx::query("CREATE TEMPORARY TABLE sync_temporal_fixture (updated_at TIMESTAMP(6) NULL, event_at DATETIME(6) NULL, empty_timestamp TIMESTAMP NULL, empty_datetime DATETIME NULL)")
            .execute(&mut *connection).await.unwrap();
        sqlx::query("SET time_zone = '+02:00'")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("INSERT INTO sync_temporal_fixture VALUES ('2026-11-28 13:30:03.123456', '2026-11-28 11:30:03.654321', NULL, NULL)")
            .execute(&mut *connection).await.unwrap();
        sqlx::query("SET time_zone = '+00:00'")
            .execute(&mut *connection)
            .await
            .unwrap();
        let row = sqlx::query("SELECT * FROM sync_temporal_fixture")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
        assert_eq!(row.column("updated_at").type_info().name(), "TIMESTAMP");
        assert_eq!(row.column("event_at").type_info().name(), "DATETIME");
        assert_eq!(
            object(row).unwrap(),
            json!({
                "updated_at": "2026-11-28T11:30:03+00:00",
                "event_at": "2026-11-28T11:30:03+00:00",
                "empty_timestamp": null,
                "empty_datetime": null
            })
        );
        drop(connection);
        pool.close().await;
    }
}
