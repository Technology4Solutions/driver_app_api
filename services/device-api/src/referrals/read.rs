use super::*;

fn range(value: &Value, end: bool) -> String {
    let text = scalar(value);
    let text = text.trim();
    let bytes = text.as_bytes();
    let date_prefix = bytes.len() >= 10 && bytes[4] == b'-' && bytes[7] == b'-'
        && bytes[..10].iter().enumerate().all(|(i,b)| i == 4 || i == 7 || b.is_ascii_digit());
    if date_prefix {format!("{} {}",&text[..10],if end {"23:59:59"} else {"00:00:00"})} else {text.into()}
}

pub(super) async fn list(pool: &MySqlPool, p: &Value) -> Result<Value, Error> {
    let page = present(p,"page").map(integer).unwrap_or(1).max(1);
    let size = present(p,"page_size").map(integer).unwrap_or(10).clamp(1,200);
    let mut condition = String::from("r.submitter_user_id=?");
    let mut args = vec![json!(integer(&p["submitter_user_id"]))];
    if nonempty(&p["status"]) {condition.push_str(" AND r.status=?");args.push(p["status"].clone());}
    let explicit = nonempty(&p["incident_from"]) || nonempty(&p["incident_to"]);
    if nonempty(&p["incident_from"]) {condition.push_str(" AND r.incident_datetime>=?");args.push(json!(range(&p["incident_from"],false)));}
    if nonempty(&p["incident_to"]) {condition.push_str(" AND r.incident_datetime<=?");args.push(json!(range(&p["incident_to"],true)));}
    if !explicit {
        condition.push_str(" AND (r.submission_datetime>=? OR r.status<>?)");
        args.extend([json!((Utc::now()-chrono::Duration::days(30)).format("%Y-%m-%d 00:00:00").to_string()),json!("Closed")]);
    }
    let total = rows(pool,&format!("SELECT COUNT(*) AS cnt FROM referral r WHERE {condition}"),args.clone()).await?;
    let total = total.first().map(|r|integer(&r["cnt"])).unwrap_or(0);
    let sql = format!("SELECT r.id,r.business_id,r.submitter_user_id,r.incident_datetime,r.submission_datetime,r.bus_number,r.route_id,r.route_number,r.status,r.driver_last_seen_at,r.created_at,r.updated_at FROM referral r WHERE {condition} ORDER BY r.submission_datetime DESC,r.id DESC LIMIT ? OFFSET ?");
    args.extend([json!(size),json!(page.saturating_sub(1).saturating_mul(size))]);
    let mut items = Vec::new();
    for mut row in rows(pool,&sql,args).await? {
        let id = integer(&row["id"]);
        let counts = rows(pool,"SELECT (SELECT COUNT(*) FROM referral_student WHERE referral_id=?) AS student_count,(SELECT COUNT(*) FROM referral_behavior_selection WHERE referral_id=?) AS behavior_count,(SELECT COUNT(*) FROM referral_photo WHERE referral_id=?) AS photo_count,(SELECT MAX(created_at) FROM referral_comment WHERE referral_id=? AND visible_to_driver=1) AS last_comment_at",vec![json!(id);4]).await?;
        let counts = &counts[0];
        for field in ["student_count","behavior_count","photo_count"] {row[field] = json!(integer(&counts[field]));}
        row["last_comment_at"] = counts["last_comment_at"].clone();
        let user = integer(&row["submitter_user_id"]);
        row["submitter"] = json!({"user_id":user,"name":name(pool,user).await?});
        items.push(row);
    }
    Ok(json!({"items":items,"total":total,"page":page,"page_size":size}))
}

pub(super) async fn behaviors(pool: &MySqlPool, p: &Value) -> Result<Value, Error> {
    let mut sql = String::from("SELECT id,business_id,description,sort_order,active,created_at FROM referral_behavior_item WHERE business_id=?");
    if !nonempty(&p["include_inactive"]) {sql.push_str(" AND active=1");}
    sql.push_str(" ORDER BY sort_order ASC,id ASC");
    Ok(json!({"items":rows(pool,&sql,vec![json!(integer(&p["business_id"]))]).await?}))
}

pub(super) async fn detail(pool: &MySqlPool, p: &Value) -> Result<Value, Error> {
    let id = integer(&p["referral_id"]);
    let role = scalar(&p["requester_role"]).to_lowercase();
    let driver = role == "driver";
    let mut row = rows(pool,"SELECT * FROM referral WHERE id=?",vec![json!(id)]).await?.into_iter().next().ok_or("Referral not found.")?;
    if driver && integer(&row["submitter_user_id"]) != integer(&p["requester_user_id"]) {
        return Err("Access denied: drivers can only view their own referrals.".into());
    }
    let mut students = Vec::new();
    for student in rows(pool,"SELECT user_id FROM referral_student WHERE referral_id=? ORDER BY id",vec![json!(id)]).await? {
        let user = integer(&student["user_id"]);
        let doc = if user <= 0 {Value::Null} else {
            rows(pool,"SELECT document_id FROM users WHERE user_id=?",vec![json!(user)]).await?.first().map(|r|r["document_id"].clone()).unwrap_or(Value::Null)
        };
        students.push(json!({"user_id":user,"name":name(pool,user).await?,"document_id":doc}));
    }
    let behaviors = rows(pool,"SELECT bi.id,bi.description,bi.sort_order FROM referral_behavior_selection sel INNER JOIN referral_behavior_item bi ON bi.id=sel.referral_behavior_item_id WHERE sel.referral_id=? ORDER BY bi.sort_order ASC,bi.id ASC",vec![json!(id)]).await?;
    let assets = std::env::var("ASSETS_SERVER_FOLDER").unwrap_or_default();
    let mut photos = Vec::new();
    for mut photo in rows(pool,"SELECT id,file_path,storage_url,created_at FROM referral_photo WHERE referral_id=? ORDER BY id ASC",vec![json!(id)]).await? {
        let url = photo_url(&photo,&assets);
        if !url.is_empty() {photo["url"]=json!(url);photos.push(photo);}
    }
    let sql = format!("SELECT id,author_user_id,comment_text,is_management,visible_to_driver,created_at FROM referral_comment WHERE referral_id=? {} ORDER BY created_at ASC,id ASC",if driver {"AND visible_to_driver=1"} else {""});
    let mut comments = rows(pool,&sql,vec![json!(id)]).await?;
    for comment in &mut comments {
        comment["author_name"] = json!(name(pool,integer(&comment["author_user_id"])).await?);
        for field in ["is_management","visible_to_driver"] {comment[field]=json!(integer(&comment[field]));}
    }
    let mut history = rows(pool,"SELECT id,from_status,to_status,changed_by_user_id,note,created_at FROM referral_status_history WHERE referral_id=? ORDER BY created_at ASC,id ASC",vec![json!(id)]).await?;
    for entry in &mut history {entry["changed_by_name"]=json!(name(pool,integer(&entry["changed_by_user_id"])).await?);}
    let user = integer(&row["submitter_user_id"]);
    row["submitter"]=json!({"user_id":user,"name":name(pool,user).await?});
    row["students"]=json!(students);row["behaviors"]=json!(behaviors);row["photos"]=json!(photos);
    row["comments"]=json!(comments);row["status_history"]=json!(history);
    Ok(row)
}

async fn name(pool: &MySqlPool, id: i64) -> Result<String, Error> {
    if id <= 0 {return Ok(String::new());}
    let row=rows(pool,"SELECT first_name,second_name,first_last_name,second_last_name FROM users WHERE user_id=?",vec![json!(id)]).await?;
    let Some(row)=row.first() else {return Ok(format!("User #{id}"));};
    Ok(["first_name","second_name","first_last_name","second_last_name"].into_iter().filter(|field|nonempty(&row[*field])).map(|field|scalar(&row[field])).collect::<Vec<_>>().join(" "))
}
fn collapse(url: &str) -> String {
    let (prefix, rest) = url.find("://").map_or(("",url),|pos|url.split_at(pos+3));
    let mut result=prefix.to_owned();
    let mut slash=false;
    for c in rest.chars() {if c != '/' || !slash {result.push(c);} slash=c == '/';}
    result
}
pub(super) fn photo_url(photo: &Value, assets: &str) -> String {
    let url=scalar(&photo["storage_url"]); let url=url.trim();
    let path=scalar(&photo["file_path"]);let path=path.trim();
    if url.to_ascii_lowercase().starts_with("http://") || url.to_ascii_lowercase().starts_with("https://") {return collapse(url);}
    if url.starts_with('/') && !assets.is_empty() {return collapse(&format!("{}{url}",assets.trim_end_matches('/')));}
    if !path.is_empty() && !path.contains('/') && !path.contains('\\') {
        return if assets.is_empty() {format!("/referral_photos/{path}")} else {collapse(&format!("{}/referral_photos/{path}",assets.trim_end_matches('/')))};
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn date_filters_use_leading_date_without_new_date_validation() {
        assert_eq!(range(&json!(" 2026-12-16T17:30:00Z"),false),"2026-12-16 00:00:00");
        assert_eq!(range(&json!("2026-12-16"),true),"2026-12-16 23:59:59");
        assert_eq!(range(&json!("not a date"),true),"not a date");
    }
    #[test]
    fn photo_resolution_matches_legacy_and_hostless_rows() {
        for (photo,assets,expected) in [
            (json!({"storage_url":"https://assets.test//referral_photos///a.jpg"}),"","https://assets.test/referral_photos/a.jpg"),
            (json!({"storage_url":"/referral_photos/a.jpg"}),"https://assets.test/","https://assets.test/referral_photos/a.jpg"),
            (json!({"file_path":"a.jpg"}),"","/referral_photos/a.jpg"),
            (json!({"file_path":"/storage/emulated/a.jpg"}),"https://assets.test",""),
        ] {assert_eq!(photo_url(&photo,assets),expected);}
    }
}
