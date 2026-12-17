use super::*;

pub(super) async fn save(pool: &MySqlPool, p: &Value) -> Result<Value, Error> {
    let timestamp = now();
    let device = optional(p,"device_id");
    let local = optional(p,"local_id");
    let mut tx = pool.begin().await?;
    let existing: Option<i64> = if !device.is_null() && !local.is_null() {
        query("SELECT id FROM referral WHERE device_id=? AND local_id=?",vec![device.clone(),local.clone()])?
            .fetch_optional(&mut *tx).await?.map(|r| r.try_get("id")).transpose()?
    } else {None};
    let route = present(p,"route_id").map(|v|json!(integer(v))).unwrap_or(Value::Null);
    let fields = vec![json!(integer(&p["business_id"])),json!(integer(&p["submitter_user_id"])),
        optional(p,"incident_datetime"),default(p,"submission_datetime",json!(timestamp)),optional(p,"bus_number"),route,
        optional(p,"route_number"),default(p,"status",json!("Submitted")),optional(p,"details")];
    let id = if let Some(id) = existing {
        let mut args = fields; args.extend([json!(timestamp),json!(id)]);
        execute(&mut tx,"UPDATE referral SET business_id=?,submitter_user_id=?,incident_datetime=?,submission_datetime=?,bus_number=?,route_id=?,route_number=?,status=?,details=?,updated_at=? WHERE id=?",args).await?;
        execute(&mut tx,"DELETE FROM referral_student WHERE referral_id=?",vec![json!(id)]).await?;
        execute(&mut tx,"DELETE FROM referral_behavior_selection WHERE referral_id=?",vec![json!(id)]).await?;
        id
    } else {
        let mut args = vec![device,local.clone()];args.extend(fields);args.extend([json!(timestamp),json!(timestamp)]);
        execute(&mut tx,"INSERT INTO referral(device_id,local_id,business_id,submitter_user_id,incident_datetime,submission_datetime,bus_number,route_id,route_number,status,details,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",args).await?.last_insert_id() as i64
    };
    associations(&mut tx,id,p).await?;
    for url in values(&p["photo_urls"]) {
        let url = if url.is_string() {scalar(url)} else {scalar(&url["url"])};
        if !url.is_empty() {
            execute(&mut tx,"INSERT INTO referral_photo(referral_id,file_path,storage_url) VALUES(?,'',?)",vec![json!(id),json!(url)]).await?;
        }
    }
    // Device-local photo paths are intentionally ignored; uploadPhoto owns bytes.
    tx.commit().await?;
    if existing.is_none() {
        // Cloud's notification hook only logs. The DB's management_unread default
        // supplies the management badge; do not reset that flag on a resync.
        tracing::info!(referral_id=id,business_id=integer(&p["business_id"]),"new referral available for management review");
    }
    Ok(json!({"referral_id":id,"local_id":local}))
}

async fn associations(conn: &mut MySqlConnection, id: i64, p: &Value) -> Result<(), Error> {
    for user in ids(&p["student_ids"],"user_id") {
        execute(conn,"INSERT INTO referral_student(referral_id,user_id) VALUES(?,?)",vec![json!(id),json!(user)]).await?;
    }
    // Cloud validates existence, but does not impose active/business restrictions.
    // Preserve order and duplicate inputs rather than silently deduplicating them.
    for behavior in ids(&p["behavior_item_ids"],"id") {
        let exists:Option<i64> = sqlx::query_scalar("SELECT id FROM referral_behavior_item WHERE id=?")
            .bind(behavior).fetch_optional(&mut *conn).await?;
        if exists.is_some() {
            execute(conn,"INSERT INTO referral_behavior_selection(referral_id,referral_behavior_item_id) VALUES(?,?)",vec![json!(id),json!(behavior)]).await?;
        } else {
            tracing::warn!(referral_id=id,behavior_id=behavior,"unknown referral behavior dropped");
        }
    }
    Ok(())
}

pub(super) async fn edit(pool: &MySqlPool, p: &Value) -> Result<Value, Error> {
    let id = integer(&p["referral_id"]);
    let submitter = integer(&p["submitter_user_id"]);
    let existing = rows(pool,"SELECT id,submitter_user_id,status FROM referral WHERE id=?",vec![json!(id)]).await?
        .into_iter().next().ok_or("Referral not found.")?;
    if integer(&existing["submitter_user_id"]) != submitter {return Err("You are not allowed to edit this referral.".into());}
    let from = &existing["status"];
    if from == "Closed" {return Err("Closed referrals cannot be edited.".into());}
    let timestamp = now();
    let route = present(p,"route_id").map(|v|json!(integer(v))).unwrap_or(Value::Null);
    let mut tx = pool.begin().await?;
    execute(&mut tx,"UPDATE referral SET incident_datetime=?,bus_number=?,route_id=?,route_number=?,details=?,status='Modified',management_unread=1,updated_at=? WHERE id=?",
        vec![optional(p,"incident_datetime"),optional(p,"bus_number"),route,optional(p,"route_number"),optional(p,"details"),json!(timestamp),json!(id)]).await?;
    execute(&mut tx,"DELETE FROM referral_student WHERE referral_id=?",vec![json!(id)]).await?;
    execute(&mut tx,"DELETE FROM referral_behavior_selection WHERE referral_id=?",vec![json!(id)]).await?;
    associations(&mut tx,id,p).await?;
    let folder = std::env::var("REFERRAL_PHOTO_FOLDER_FULL_PATH").unwrap_or_else(|_| "/var/www/html/assets/referral_photos/".into());
    for photo_id in ids(&p["removed_photo_ids"],"id") {
        let photo:Option<(Option<String>,)> = sqlx::query_as("SELECT file_path FROM referral_photo WHERE id=? AND referral_id=?")
            .bind(photo_id).bind(id).fetch_optional(&mut *tx).await?;
        if let Some((path,)) = photo {
            let path = path.unwrap_or_default();
            let path = path.trim();
            if !path.is_empty() && !path.contains('/') && !path.contains('\\') {
                let _ = tokio::fs::remove_file(std::path::Path::new(&folder).join(path)).await;
            }
            execute(&mut tx,"DELETE FROM referral_photo WHERE id=? AND referral_id=?",vec![json!(photo_id),json!(id)]).await?;
        }
    }
    if from != "Modified" {
        execute(&mut tx,"INSERT INTO referral_status_history(referral_id,from_status,to_status,changed_by_user_id,note,created_at) VALUES(?,?,'Modified',?,'Edited by driver',?)",
            vec![json!(id),from.clone(),json!(submitter),json!(timestamp)]).await?;
    }
    tx.commit().await?;
    Ok(json!({"referral_id":id,"status":"Modified","from_status":from}))
}
