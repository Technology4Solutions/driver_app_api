use super::*;
pub async fn save(
    s: &mut Store<'_>,
    p: &Value,
    result: &mut Value,
    kind: i64,
    id: &Value,
) -> Result<(), Error> {
    for (key, table, target, stamp) in [
        ("Buses", "bus_driver_relationship", "buses", false),
        ("RouteGroups", "user_route_group", "routeGroups", false),
    ] {
        if kind != 4 || p.get(key).is_none() {
            continue;
        }
        let entries = list(&p[key])?;
        s.exec(
            &format!("DELETE FROM `{table}` WHERE user_id=?"),
            &[id.clone()],
        )
        .await?;
        if entries.is_empty() {
            continue;
        }
        let mut saved = Vec::new();
        for e in entries {
            let data = if key == "Buses" {
                json!({"user_id":id,"bus_id":field(&e,"bus_id")?,"assign_date":field(&e,"assign_date")?,"end_date":field(&e,"end_date")?,"relation_type_id":field(&e,"relation_type")?})
            } else {
                json!({"user_id":id,"id_route_group":field(&e,"id_route_group")?,"assigned_at":field(&e,"assign_date")?})
            };
            saved.push(s.entity(table, data, stamp).await?);
        }
        result[target] = json!(saved);
    }
    s.exec(
        "DELETE FROM users_relationship WHERE user_id=?",
        &[id.clone()],
    )
    .await?;
    if (kind == 2 || kind == 3)
        && p.get("Relationship")
            .is_some_and(|v| v.is_array() || v.is_object())
    {
        for e in list(&p["Relationship"])? {
            let lookup = if kind == 2 {
                field(&e, "stakeholder_id")?
            } else {
                field(&e, "user_id")?
            };
            let stakeholder = s
                .one(
                    "SELECT stakeholder_id FROM stakeholders WHERE user_id=? LIMIT 1",
                    &[lookup.clone()],
                )
                .await?;
            if let Some(stakeholder) = stakeholder {
                let mut rel = json!({"user_id":id,"stakeholder_id":stakeholder["stakeholder_id"]});
                if kind == 2 {
                    rel["stakeholder_type_id"] = field(&e, "contact_type")?.clone();
                    rel["stakeholder_rol_type_id"] = field(&e, "contact_role")?.clone();
                }
                s.entity("users_relationship", rel, false).await?;
            } else if kind == 2 {
                return Err("Undefined array key 0".into());
            }
        }
    }
    if kind == 4 && p.get("Driver").is_some() {
        let entries = list(&p["Driver"])?;
        if entries.is_empty() {
            if s.one(
                "SELECT user_id FROM driver_type_relationship WHERE user_id=? LIMIT 1",
                &[id.clone()],
            )
            .await?
            .is_some()
            {
                return Err("Missing Driver entry".into());
            }
            result["Driver"] = json!([]);
        } else {
            let code = entries
                .first()
                .and_then(|e| e.get("driver_type"))
                .and_then(|e| e.get("status_id"))
                .ok_or("Missing driver type")?;
            if s.one(
                "SELECT user_id FROM driver_type_relationship WHERE user_id=? LIMIT 1",
                &[id.clone()],
            )
            .await?
            .is_some()
            {
                s.exec(
                    "UPDATE driver_type_relationship SET driver_type_id=? WHERE user_id=?",
                    &[code.clone(), id.clone()],
                )
                .await?;
                result["Driver"] = json!({});
            } else {
                let mut saved = Vec::new();
                for _ in entries.iter() {
                    saved.push(
                        s.entity(
                            "driver_type_relationship",
                            json!({"user_id":id,"driver_type_id":code}),
                            false,
                        )
                        .await?,
                    );
                }
                result["Driver"] = json!(saved);
            }
        }
    }
    if kind == 2 && p.get("Students").is_some() {
        let entries = list(&p["Students"])?;
        if entries.is_empty() {
            if s.one(
                "SELECT user_id FROM students WHERE user_id=? LIMIT 1",
                &[id.clone()],
            )
            .await?
            .is_some()
            {
                return Err("Missing Students entry".into());
            }
            result["Students"] = json!([]);
        } else {
            let first = entries.first().ok_or("Missing student profile")?;
            let grade = field(field(first, "grade_id")?, "department_id")?;
            if s.one(
                "SELECT user_id FROM students WHERE user_id=? LIMIT 1",
                &[id.clone()],
            )
            .await?
            .is_some()
            {
                s.exec("UPDATE students SET grade_id=?,eligibility=?,special_ed=?,district_id_enr=?,district_id_ins=?,mileage=?,days_in_term=? WHERE user_id=?",&[grade.clone(),field(first,"eligibility")?.clone(),field(first,"special_ed")?.clone(),field(first,"district_id_enr")?.clone(),field(first,"district_id_ins")?.clone(),field(first,"mileage")?.clone(),field(first,"days_in_term")?.clone(),id.clone()]).await?;
                result["Students"] = json!({});
            } else {
                let mut saved = Vec::new();
                for mut e in entries.clone() {
                    e["grade_id"] = grade.clone();
                    e["user_id"] = id.clone();
                    saved.push(s.entity("students", e, true).await?);
                }
                result["Students"] = json!(saved);
            }
        }
    }
    if p.get("PhoneNumbers").is_some() {
        let old = s
            .rows(
                "SELECT phone_number_id FROM phone_numbers_relationship WHERE user_id=?",
                &[id.clone()],
            )
            .await?;
        for phone in old {
            s.exec(
                "DELETE FROM phone_numbers WHERE phone_number_id=?",
                &[phone["phone_number_id"].clone()],
            )
            .await?;
        }
        s.exec(
            "DELETE FROM phone_numbers_relationship WHERE user_id=?",
            &[id.clone()],
        )
        .await?;
        for e in list(&p["PhoneNumbers"])? {
            let number = field(&e, "phone_number")?;
            let name = field(&e, "phone_name")?;
            if !number.is_null() && number != &json!("") && number != &json!(false) {
                let phone = s
                    .entity(
                        "phone_numbers",
                        json!({"phone_name":name,"phone_number":number,"last_update":now()}),
                        false,
                    )
                    .await?;
                s.entity("phone_numbers_relationship",json!({"user_id":id,"phone_number_id":phone["phone_number_id"],"last_update":now()}),false).await?;
            }
        }
        // The PHP wrapper never returns its resultTrans value.
        result["PhoneNumbers"] = Value::Null;
    }
    if p.get("Address").is_some() {
        let old = s
            .one(
                "SELECT address_id FROM address_relationship WHERE user_id=? LIMIT 1",
                &[id.clone()],
            )
            .await?;
        if let Some(old) = &old {
            s.exec(
                "DELETE FROM address WHERE address_id=?",
                &[old["address_id"].clone()],
            )
            .await?;
            s.exec(
                "DELETE FROM address_relationship WHERE user_id=?",
                &[id.clone()],
            )
            .await?;
        }
        let mut saved = Vec::new();
        for e in list(&p["Address"])? {
            let address = field(field(&e, "address")?, "address")?;
            let latitude = field(&e, "latitude")?;
            let longitude = field(&e, "longitude")?;
            if !address.is_null() && address != &json!("") && address != &json!(false) {
                let address=s.entity("address",json!({"address":address,"latitude":latitude,"longitude":longitude,"last_update":now()}),false).await?;
                let rel=s.entity("address_relationship",json!({"user_id":id,"address_id":address["address_id"],"last_update":now()}),false).await?;
                saved.push(address);
                saved.push(rel);
            }
        }
        result["Address"] = if old.is_some() {
            json!(saved)
        } else {
            Value::Null
        };
    }
    if kind == 2 {
        for (key, table, target) in [
            ("Routes", "route_users", "RoutesRelationShip"),
            ("Stops", "stops_users", "StopsRelationShip"),
        ] {
            let entries = list(field(p, key)?)?;
            s.exec(
                &format!("DELETE FROM `{table}` WHERE user_id=?"),
                &[id.clone()],
            )
            .await?;
            if entries.is_empty() {
                continue;
            }
            let mut saved = Vec::new();
            for e in entries {
                let mut rel = json!({"user_id":id,"id_route":field(&e,"id_route")?,"start_time":field(&e,"start_time")?,"end_time":field(&e,"end_time")?});
                if key == "Stops" {
                    rel["id_stop"] = field(&e, "id_stop")?.clone();
                    rel["in_out"] = field(&e, "in_out")?.clone();
                }
                saved.push(s.entity(table, rel, true).await?);
            }
            result[target] = json!(saved);
        }
    }
    Ok(())
}
