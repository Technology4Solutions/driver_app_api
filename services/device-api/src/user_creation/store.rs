//! Schema-filtered entity saves. Identifiers originate only from fixed table names
//! and MySQL metadata; request values are always bound.
use super::*;
use sqlx::{MySqlConnection, Row};
use std::collections::HashMap;
pub struct Store<'a> {
    pub conn: &'a mut MySqlConnection,
    pub uid: i64,
    schemas: HashMap<&'static str, Vec<(String, String, String)>>,
}
impl<'a> Store<'a> {
    pub fn new(conn: &'a mut MySqlConnection, uid: i64) -> Self {
        Self {
            conn,
            uid,
            schemas: HashMap::new(),
        }
    }
    pub async fn rows(&mut self, sql: &str, args: &[Value]) -> Result<Vec<Value>, Error> {
        let mut q = sqlx::query(sql);
        for a in args {
            q = q.bind(if a.is_null() { None } else { Some(scalar(a)) });
        }
        q.fetch_all(&mut *self.conn)
            .await?
            .into_iter()
            .map(legacy_row)
            .collect()
    }
    pub async fn exec(&mut self, sql: &str, args: &[Value]) -> Result<(), Error> {
        let mut q = sqlx::query(sql);
        for a in args {
            q = q.bind(if a.is_null() { None } else { Some(scalar(a)) });
        }
        q.execute(&mut *self.conn).await?;
        Ok(())
    }
    pub async fn one(&mut self, sql: &str, args: &[Value]) -> Result<Option<Value>, Error> {
        Ok(self.rows(sql, args).await?.into_iter().next())
    }
    pub async fn entity(
        &mut self,
        table: &'static str,
        mut data: Value,
        stamp: bool,
    ) -> Result<Value, Error> {
        if !self.schemas.contains_key(table) {
            let rows=sqlx::query("SELECT COLUMN_NAME,DATA_TYPE,COLUMN_KEY FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? ORDER BY ORDINAL_POSITION").bind(table).fetch_all(&mut *self.conn).await?;
            let cols = rows
                .into_iter()
                .map(|r| {
                    let text = |i| -> Result<String, sqlx::Error> {
                        r.try_get::<String, _>(i).or_else(|_| {
                            r.try_get::<Vec<u8>, _>(i)
                                .map(|b| String::from_utf8_lossy(&b).into_owned())
                        })
                    };
                    Ok((text(0)?, text(1)?, text(2)?))
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()?;
            if cols.is_empty() {
                return Err(format!("Missing table {table}").into());
            }
            self.schemas.insert(table, cols);
        }
        let schema = self.schemas[table].clone();
        if stamp {
            data["session_uid"] = json!(self.uid);
        }
        let primary = schema
            .iter()
            .find(|c| c.2 == "PRI")
            .map(|c| c.0.clone())
            .ok_or("Missing entity primary key")?;
        let mut fields = data.as_object().ok_or("Invalid entity")?.clone();
        // Cake retains virtual fields in the returned entity, but writes schema fields only.
        let columns = fields
            .keys()
            .filter(|k| schema.iter().any(|c| &c.0 == *k))
            .cloned()
            .collect::<Vec<_>>();
        let pk = fields.get(&primary).cloned();
        let existing = if let Some(pk) = &pk {
            self.one(
                &format!("SELECT `{primary}` FROM `{table}` WHERE `{primary}`=? LIMIT 1"),
                &[pk.clone()],
            )
            .await?
            .is_some()
        } else {
            false
        };
        let names = columns
            .iter()
            .filter(|k| !existing || **k != primary)
            .cloned()
            .collect::<Vec<_>>();
        let sql = if existing {
            format!(
                "UPDATE `{table}` SET {} WHERE `{primary}`=?",
                names
                    .iter()
                    .map(|k| format!("`{k}`=?"))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        } else {
            format!(
                "INSERT INTO `{table}` ({}) VALUES ({})",
                names
                    .iter()
                    .map(|k| format!("`{k}`"))
                    .collect::<Vec<_>>()
                    .join(","),
                vec!["?"; names.len()].join(",")
            )
        };
        let mut q = sqlx::query(&sql);
        for name in &names {
            let v = &fields[name];
            q = q.bind(if v.is_null() { None } else { Some(scalar(v)) });
        }
        if existing {
            q = q.bind(pk.as_ref().map(scalar));
        }
        let saved = q.execute(&mut *self.conn).await?;
        if pk.is_none() {
            fields.insert(primary.clone(), json!(saved.last_insert_id()));
        }
        let stored = self
            .one(
                &format!("SELECT * FROM `{table}` WHERE `{primary}`=? LIMIT 1"),
                &[fields[&primary].clone()],
            )
            .await?
            .ok_or("Saved entity missing")?;
        for key in columns {
            if let Some(v) = stored.get(&key) {
                fields.insert(key, v.clone());
            }
        }
        Ok(Value::Object(fields))
    }
}
