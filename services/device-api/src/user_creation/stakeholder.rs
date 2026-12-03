use super::*;
const INVALID_CHILD: &str =
    "The Contact cannot be registered since the Student ID(s) do not exist in the database.";
pub async fn create(
    Extension(identity): Extension<crate::auth_sessions::Identity>,
    Extension(pool): Extension<MySqlPool>,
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
    match run_mode(&pool, p, identity.user_id, "", true).await {
        Ok(response) => Json(response),
        Err(error) => {
            tracing::error!(%error,"stakeholder user creation failed");
            Json(reply(json!(3), &error.to_string(), json!([])))
        }
    }
}
pub(super) async fn link(s: &mut Store<'_>, p: &Value, mut user: Value) -> Result<Value, Error> {
    if let Some(old) = p["Users"].get("stakeholder_id").filter(|v| !v.is_null()) {
        s.exec(
            "DELETE FROM users_relationship WHERE stakeholder_id=?",
            &[old.clone()],
        )
        .await?;
        s.exec(
            "DELETE FROM stakeholders WHERE user_id=?",
            &[user["user_id"].clone()],
        )
        .await?;
    }
    let profile = s
        .entity("stakeholders", json!({"user_id":user["user_id"]}), false)
        .await?;
    let relationships = list(field(p, "Relationship")?)?;
    let first = relationships.first().ok_or(INVALID_CHILD)?;
    let entries = if first.get("document_id").is_some_and(|v| !v.is_null()) {
        let documents = relationships
            .iter()
            .map(|e| field(e, "document_id").cloned())
            .collect::<Result<Vec<_>, _>>()?;
        // Cloud constructs an IN list and does not require all documents to match.
        let sql = format!(
            "SELECT user_id,document_id FROM users WHERE document_id IN ({})",
            vec!["?"; documents.len()].join(",")
        );
        let found = s.rows(&sql, &documents).await?;
        if found.is_empty() {
            return Err(INVALID_CHILD.into());
        }
        // Deliberately do not copy contact_type/contact_role from the request: the
        // Cloud loop reads them from these lookup rows, where they are absent.
        found
    } else if first.get("user_id").is_some_and(|v| !v.is_null()) {
        // No existence, student-type, status, or business check in Cloud's ID mode.
        relationships
    } else {
        return Err(INVALID_CHILD.into());
    };
    let mut saved = Vec::new();
    for e in entries {
        let rel = json!({"stakeholder_id":profile["stakeholder_id"],"user_id":field(&e,"user_id")?,"stakeholder_type_id":field(&e,"contact_type")?,"stakeholder_rol_type_id":field(&e,"contact_role")?});
        saved.push(s.entity("users_relationship", rel, false).await?);
    }
    user["Relationship"] = json!(saved);
    Ok(user)
}
