use super::*;
async fn relation(pool: &MySqlPool, table: &str, key: &str, value: &Value) -> Result<Value, Error> {
    Ok(one(
        pool,
        &format!("SELECT * FROM `{table}` WHERE `{key}`=? LIMIT 1"),
        &[value.clone()],
    )
    .await?
    .unwrap_or(Value::Null))
}
async fn many(
    pool: &MySqlPool,
    table: &str,
    key: &str,
    join: &str,
    user: &Value,
) -> Result<Vec<Value>, Error> {
    let links = rows(
        pool,
        &format!("SELECT * FROM `{join}` WHERE user_id=?"),
        &[user.clone()],
    )
    .await?;
    let mut result = Vec::new();
    for link in links {
        if let Some(mut target) = one(
            pool,
            &format!("SELECT * FROM `{table}` WHERE `{key}`=? LIMIT 1"),
            &[link[key].clone()],
        )
        .await?
        {
            target["_joinData"] = link;
            result.push(target);
        }
    }
    Ok(result)
}
pub(super) async fn load(pool: &MySqlPool, mut user: Value, full: bool) -> Result<Value, Error> {
    user["status"] = relation(pool, "status", "status_id", &user["status_id"]).await?;
    user["user_type"] = relation(pool, "user_type", "user_type_id", &user["user_type_id"]).await?;
    user["business"] = relation(pool, "business", "business_id", &user["business_id"]).await?;
    if full {
        user["phone_numbers"] = json!(
            many(
                pool,
                "phone_numbers",
                "phone_number_id",
                "phone_numbers_relationship",
                &user["user_id"]
            )
            .await?
        );
        user["address"] = json!(
            many(
                pool,
                "address",
                "address_id",
                "address_relationship",
                &user["user_id"]
            )
            .await?
        );
    }
    Ok(user)
}
pub(super) async fn children(pool: &MySqlPool, user: &Value) -> Result<Value, Error> {
    let profile = relation(pool, "stakeholders", "user_id", user).await?;
    let links = rows(
        pool,
        "SELECT user_id FROM users_relationship WHERE stakeholder_id=?",
        &[profile["stakeholder_id"].clone()],
    )
    .await?;
    let mut result = Vec::new();
    for link in links {
        if let Some(mut user) = one(
            pool,
            "SELECT * FROM users WHERE user_id=? LIMIT 1",
            &[link["user_id"].clone()],
        )
        .await?
        {
            user["business"]=one(pool,"SELECT business_id,business_name,status_id FROM business WHERE business_id=? LIMIT 1",&[user["business_id"].clone()]).await?.unwrap_or(json!({}));
            result.push(user);
        }
    }
    Ok(if result.is_empty() {
        Value::Null
    } else {
        json!(result)
    })
}
pub(super) async fn contacts(pool: &MySqlPool, user: &Value) -> Result<Vec<Value>, Error> {
    let links = rows(
        pool,
        "SELECT stakeholder_id FROM users_relationship WHERE user_id=?",
        &[user.clone()],
    )
    .await?;
    let mut result = Vec::new();
    for link in links {
        let Some(profile) = one(
            pool,
            "SELECT * FROM stakeholders WHERE stakeholder_id=? LIMIT 1",
            &[link["stakeholder_id"].clone()],
        )
        .await?
        else {
            continue;
        };
        let target = &profile["user_id"];
        let mut entry = json!({});
        if let Some(mut found) = one(
            pool,
            "SELECT * FROM users WHERE user_id=? AND status_id IN (1,2,3) LIMIT 1",
            &[target.clone()],
        )
        .await?
        {
            found = load(pool, found, true).await?;
            found.as_object_mut().unwrap().remove("address");
            found["stakeholders"] = json!(
                many(
                    pool,
                    "stakeholders",
                    "stakeholder_id",
                    "users_relationship",
                    target
                )
                .await?
            );
            entry["0"] = found;
        }
        let types=rows(pool,"SELECT st.stakeholder_type_id,st.stakeholder_type_name,sr.stakeholder_rol_type_id,sr.stakeholder_rol_name FROM stakeholders s LEFT JOIN users_relationship ur ON ur.stakeholder_id=s.stakeholder_id LEFT JOIN stakeholder_type st ON st.stakeholder_type_id=ur.stakeholder_type_id LEFT JOIN stakeholder_rol_type sr ON sr.stakeholder_rol_type_id=ur.stakeholder_rol_type_id WHERE s.user_id=? AND ur.user_id=?",&[target.clone(),user.clone()]).await?;
        if types.is_empty() {
            return Err("foreach() argument must be of type array|object, null given".into());
        }
        for kind in types {
            entry["student_user_id"] = user.clone();
            for key in [
                "stakeholder_type_id",
                "stakeholder_type_name",
                "stakeholder_rol_type_id",
                "stakeholder_rol_name",
            ] {
                entry[key] = kind[key].clone();
            }
        }
        let tokens=one(pool,"SELECT s.android_id,s.ios_id FROM stakeholders s LEFT JOIN users_relationship ur ON ur.stakeholder_id=s.stakeholder_id LEFT JOIN stakeholder_type st ON st.stakeholder_type_id=ur.stakeholder_type_id LEFT JOIN stakeholder_rol_type sr ON sr.stakeholder_rol_type_id=ur.stakeholder_rol_type_id WHERE s.user_id=? LIMIT 1",&[target.clone()]).await?;
        entry["StakeholderType"] = Value::Null;
        if let Some(tokens) = tokens.filter(|v| !v["android_id"].is_null()) {
            entry["android_id"] = tokens["android_id"].clone();
            entry["ios_id"] = tokens["ios_id"].clone();
        } else {
            entry["android_id"] = Value::Null;
            entry["ios_id"] = Value::Null;
        }
        result.push(entry);
    }
    Ok(result)
}
