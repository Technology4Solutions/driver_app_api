//! Cloud RecoveryPassword/sendEmailRecoverPass. Token persistence precedes email;
//! delivery results are intentionally not used to decide API success.
use crate::device_sync::{legacy_row, reply, scalar, validate_named_fields};
use crate::student_assignments::integer;
use axum::{body::Bytes, extract::rejection::BytesRejection, Extension, Json};
use serde_json::{json, Value};
use sqlx::MySqlPool;
mod prelogin_auth;
pub(crate) use prelogin_auth::is_recovery_path;
pub(crate) use prelogin_auth::RecoveryCredentials;
type Error = Box<dyn std::error::Error + Send + Sync>;
#[derive(Clone, Default)]
struct MailConfig {
    url: String,
    username: String,
    password: String,
    client: String,
    password_generation: Option<String>,
}
impl MailConfig {
    fn from_env() -> Self {
        Self {
            url: std::env::var("ANNOUNCEMENTS_URL").unwrap_or_default(),
            username: std::env::var("ANNOUNCEMENTS_USERNAME").unwrap_or_default(),
            password: std::env::var("ANNOUNCEMENTS_PASSWORD").unwrap_or_default(),
            client: std::env::var("CLIENT_NAME").unwrap_or_default(),
            password_generation: std::env::var("PASSWORD_GENERATION").ok(),
        }
    }
}
fn request(body: &Value) -> Result<&Value, Value> {
    validate_named_fields(body, "RecoveryPassword", &["email"]).map_err(|e| {
        reply(
            json!("1"),
            e["ReaxiumResponse"]["message"]
                .as_str()
                .unwrap_or("Invalid Json Header"),
            json!([]),
        )
    })
}
pub async fn send(
    Extension(pool): Extension<MySqlPool>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    let body = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let p = match request(&body) {
        Ok(p) => p,
        Err(response) => return Json(response),
    };
    match recover(&pool, p, &MailConfig::from_env()).await {
        Ok(response) => Json(response),
        Err(error) => {
            tracing::error!(%error,"password recovery failed");
            Json(reply(json!(13), &error.to_string(), json!([])))
        }
    }
}
fn informational(message: &str) -> Value {
    reply(json!(""), message, json!([]))
}
async fn recover(pool: &MySqlPool, p: &Value, mail: &MailConfig) -> Result<Value, Error> {
    let user=sqlx::query("SELECT user_id,user_type_id,email,first_name,first_last_name FROM users WHERE email=? AND status_id=1 LIMIT 1")
  .bind(scalar(&p["email"])).fetch_optional(pool).await?.map(legacy_row).transpose()?;
    let Some(user) = user else {
        return Ok(informational(
            "The email address does not exist or it is invalid",
        ));
    };
    if ![1, 3, 4, 5, 8].contains(&integer(&user["user_type_id"])) {
        return Ok(informational("The user type is invalid"));
    }
    let access: Option<Option<String>> = sqlx::query_scalar(
        "SELECT user_login_name FROM user_access_data WHERE user_id=? AND access_type_id=1 LIMIT 1",
    )
    .bind(scalar(&user["user_id"]))
    .fetch_optional(pool)
    .await?;
    let Some(username) = access else {
        return Ok(informational(
            "The email received does not have an active user and password.",
        ));
    };
    let token = token(pool).await?;
    sqlx::query("INSERT INTO security_tokens(user_id,token,status_id) VALUES(?,?,1)")
        .bind(scalar(&user["user_id"]))
        .bind(&token)
        .execute(pool)
        .await?;
    let body = json!({"ReaxiumParameters":{"EmailService":{"system_info":{"aplication_id":7,"aplication_name":"Reaxium School Bus"},"email_data":{"to":user["email"],"subject":"New Password For Reaxium","template":"recovery_password_email","attachments":false,"params":{"userFullName":format!("{} {}",scalar(&user["first_name"]),scalar(&user["first_last_name"])),"userName":username,"token":token,"url":mail.password_generation}}}}});
    // Cloud logs curl failures but does not inspect the response or roll back token
    // creation. Avoid logging payloads, credentials, reset tokens or recipient data.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    match client
        .post(format!("{}api/email/send", mail.url))
        .basic_auth(&mail.username, Some(&mail.password))
        .header("User-Agent", "ReaxiumAPI/1.0")
        .header("client-name", &mail.client)
        .header("application-name", "SchoolBus Legacy")
        .json(&body)
        .send()
        .await
    {
        Ok(response) => {
            if !response.status().is_success() {
                tracing::warn!(
                    status = response.status().as_u16(),
                    "recovery email service returned an error"
                );
            }
        }
        Err(_) => tracing::warn!("recovery email service unavailable"),
    }
    Ok(reply(json!(0), "Successfully Sent Email", json!([])))
}
async fn token(pool: &MySqlPool) -> Result<String, Error> {
    let today = chrono::Utc::now()
        .with_timezone(&chrono_tz::America::New_York)
        .format("%Y-%m-%d")
        .to_string();
    let generated: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM security_tokens WHERE DATE(create_date)>=?")
            .bind(&today)
            .fetch_one(pool)
            .await?;
    if generated == 0 {
        sqlx::query(
            "UPDATE security_tokens SET status_id=3 WHERE status_id=1 AND DATE(create_date)<?",
        )
        .bind(&today)
        .execute(pool)
        .await?;
    }
    loop {
        let mut token = String::new();
        let alphabet = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
        while token.len() < 10 {
            let mut random = [0u8; 16];
            getrandom::getrandom(&mut random).map_err(|_| "random source unavailable")?;
            for value in random {
                if value < 248 {
                    token.push(alphabet[value as usize % 62] as char);
                    if token.len() == 10 {
                        break;
                    }
                }
            }
        }
        let exists: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM security_tokens WHERE token=? AND status_id NOT IN (2,3) LIMIT 1",
        )
        .bind(&token)
        .fetch_optional(pool)
        .await?;
        if exists.is_none() {
            return Ok(token);
        }
    }
}
#[cfg(test)]
mod tests;
