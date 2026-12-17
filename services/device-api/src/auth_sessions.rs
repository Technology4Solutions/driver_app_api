//! Redis-backed sessions; Cloud MySQL credentials and assignments remain read-only.
use crate::{auth, device_status::Config};
use axum::{
    extract::rejection::JsonRejection,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use redis::AsyncCommands;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::MySqlPool;
use std::{collections::HashMap, sync::Arc, time::Duration};

type Error = Box<dyn std::error::Error + Send + Sync>;
// Maximum lifetime; actual expiry is 04:00 UTC after the original login date.
pub const REFRESH_LIFETIME_SECONDS: u64 = 28 * 3600;
fn refresh_deadline(issued_at: u64) -> Option<u64> {
    let issued = chrono::DateTime::from_timestamp(i64::try_from(issued_at).ok()?, 0)?;
    let cutoff = issued.date_naive().succ_opt()?.and_hms_opt(4, 0, 0)?;
    u64::try_from(cutoff.and_utc().timestamp()).ok()
}
fn refresh_window_valid(record: &HashMap<String, String>, now: u64) -> bool {
    let Some(issued) = record.get("issued_at").and_then(|s| s.parse::<u64>().ok()) else {
        return false;
    };
    let expiry = record.get("expires_at").and_then(|s| s.parse::<u64>().ok());
    issued <= now && expiry.is_some() && expiry == refresh_deadline(issued)
        && expiry.is_some_and(|expiry| now < expiry)
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Identity {
    pub user_id: i64,
    pub session_id: String,
}
pub(crate) fn hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}
fn nonce() -> Result<String, Error> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|_| "secure random source unavailable")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn refresh_secret() -> Result<String, Error> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| "secure random source unavailable")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
pub(crate) fn session_key(sid: &str) -> String {
    format!("driver_api:auth:v2:session:{sid}")
}
fn user_key(uid: i64) -> String {
    format!("driver_api:auth:v2:user:{uid}")
}
async fn connection() -> Result<redis::aio::MultiplexedConnection, Error> {
    let url = std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379/".into());
    let client = redis::Client::open(url)?;
    let settings = redis::AsyncConnectionConfig::new()
        .set_connection_timeout(Duration::from_secs(3))
        .set_response_timeout(Duration::from_secs(3));
    Ok(client
        .get_multiplexed_async_connection_with_config(&settings)
        .await?)
}
pub(crate) fn response(status: StatusCode, body: Value) -> Response {
    let mut result = (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::PRAGMA, "no-cache"),
        ],
        Json(body),
    )
        .into_response();
    if status == StatusCode::UNAUTHORIZED {
        result
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, "Bearer".parse().unwrap());
    }
    result
}
pub(crate) fn failure(status: StatusCode) -> Response {
    let message = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "Invalid Authentication",
        StatusCode::BAD_REQUEST => "Invalid request",
        StatusCode::PAYLOAD_TOO_LARGE => "Request body too large",
        _ => "Authentication unavailable",
    };
    response(
        status,
        json!({"ReaxiumResponse":{"code":3,"message":message,"object":[]}}),
    )
}
fn tokens(
    config: &Config,
    identity: &Identity,
    refresh: String,
    lifetime: u64,
) -> Result<Value, jsonwebtoken::errors::Error> {
    Ok(
        json!({"access_token":auth::issue_token(config,&identity.user_id.to_string(),&identity.session_id)?,"token_type":"Bearer","expires_in":auth::TOKEN_LIFETIME_SECONDS,"refresh_token":refresh,"refresh_expires_in":lifetime}),
    )
}
pub(crate) async fn create(
    _pool: &MySqlPool,
    config: &Config,
    user_id: i64,
    credential_id: i64,
    password_hash: &str,
) -> Result<Value, Error> {
    let identity = Identity {
        user_id,
        session_id: nonce()?,
    };
    // A 128-bit locator plus a 256-bit secret form the 96-character refresh
    // token. Knowing the locator alone is insufficient for authentication.
    let refresh = format!("{}{}", identity.session_id, refresh_secret()?);
    let issued = jsonwebtoken::get_current_timestamp();
    let expires = refresh_deadline(issued).ok_or("invalid session issue date")?;
    let body = tokens(config, &identity, refresh.clone(), expires - issued)?;
    let mut conn = connection().await?;
    let result:i32=redis::Script::new(r#"
        if redis.call('EXISTS',KEYS[1])==1 then return 0 end
        local generation=redis.call('GET',KEYS[2])
        if not generation then generation=ARGV[1] end
        redis.call('SET',KEYS[2],generation,'EX',ARGV[7])
        redis.call('HSET',KEYS[1],'user_id',ARGV[2],'credential_id',ARGV[3],
            'credential_hash',ARGV[4],'refresh_hash',ARGV[5],'expires_at',ARGV[6],'generation',generation,'issued_at',ARGV[8])
        redis.call('EXPIREAT',KEYS[1],ARGV[6])
        return 1
    "#).key(session_key(&identity.session_id)).key(user_key(user_id))
        .arg(nonce()?).arg(user_id).arg(credential_id).arg(hash(password_hash)).arg(hash(&refresh)).arg(expires).arg(REFRESH_LIFETIME_SECONDS).arg(issued)
        .invoke_async(&mut conn).await?;
    if result != 1 {
        return Err("session locator collision".into());
    }
    Ok(body)
}
pub(crate) async fn active(pool: &MySqlPool, identity: &Identity) -> Result<bool, Error> {
    // Check current Cloud credentials on every admission; no MySQL writes or new tables.
    let credentials:Vec<(i64,Option<String>)>=sqlx::query_as("SELECT CAST(a.user_access_data_id AS SIGNED),a.user_hash_password FROM user_access_data a JOIN users u ON u.user_id=a.user_id WHERE a.user_id=? AND a.access_type_id=1 AND a.status_id=1 AND u.status_id=1")
        .bind(identity.user_id).fetch_all(pool).await?;
    let mut conn = connection().await?;
    let record: HashMap<String, String> = conn.hgetall(session_key(&identity.session_id)).await?;
    if record.is_empty() {
        return Ok(false);
    }
    // A mismatched subject cannot invalidate someone else's session.
    if record.get("user_id") != Some(&identity.user_id.to_string()) {
        return Ok(false);
    }
    let generation: Option<String> = conn.get(user_key(identity.user_id)).await?;
    let valid = generation.is_some()
        && record.get("generation") == generation.as_ref()
        && refresh_window_valid(&record, jsonwebtoken::get_current_timestamp())
        && credentials.iter().any(|(id, password)| {
            record.get("credential_id") == Some(&id.to_string())
                && password
                    .as_ref()
                    .is_some_and(|p| record.get("credential_hash") == Some(&hash(p)))
        });
    if !valid {
        let _: usize = conn.del(session_key(&identity.session_id)).await?;
    }
    Ok(valid)
}
#[derive(Deserialize)]
pub struct Refresh {
    refresh_token: String,
}
pub async fn refresh(
    Extension(config): Extension<Arc<Config>>,
    pool: Option<Extension<MySqlPool>>,
    body: Result<Json<Refresh>, JsonRejection>,
) -> Response {
    if config.jwt_secret.len() < 32 {
        return failure(StatusCode::SERVICE_UNAVAILABLE);
    }
    let Ok(Json(input)) = body else {
        return failure(StatusCode::BAD_REQUEST);
    };
    if input.refresh_token.len() != 96
        || !input.refresh_token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return failure(StatusCode::UNAUTHORIZED);
    }
    let Some(Extension(pool)) = pool else {
        return failure(StatusCode::SERVICE_UNAVAILABLE);
    };
    match rotate(&pool, &config, &input.refresh_token).await {
        Ok(Some(body)) => response(StatusCode::OK, body),
        Ok(None) => failure(StatusCode::UNAUTHORIZED),
        Err(_) => {
            tracing::error!("refresh session storage unavailable");
            failure(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}
async fn rotate(pool: &MySqlPool, config: &Config, token: &str) -> Result<Option<Value>, Error> {
    let sid = &token[..32];
    let mut conn = connection().await?;
    let record: HashMap<String, String> = conn.hgetall(session_key(sid)).await?;
    let Some(uid) = record.get("user_id").and_then(|id| id.parse::<i64>().ok()) else {
        return Ok(None);
    };
    let identity = Identity {
        user_id: uid,
        session_id: sid.into(),
    };
    if !active(pool, &identity).await? {
        return Ok(None);
    }
    let expires: u64 = record
        .get("expires_at")
        .ok_or("missing session expiry")?
        .parse()?;
    let next = format!("{sid}{}", refresh_secret()?);
    let body = tokens(
        config,
        &identity,
        next.clone(),
        expires.saturating_sub(jsonwebtoken::get_current_timestamp()),
    )?;
    // Replay markers live in the SAME hash as the current refresh hash. They
    // cannot be independently evicted and outlive neither the session nor its TTL.
    let result: i32 = redis::Script::new(
        r#"
        if redis.call('EXISTS',KEYS[1])==0 then return 0 end
        local generation=redis.call('GET',KEYS[2])
        if not generation or generation~=redis.call('HGET',KEYS[1],'generation') then
            redis.call('DEL',KEYS[1]); return 0
        end
        local expiry=tonumber(redis.call('HGET',KEYS[1],'expires_at'))
        if not expiry or expiry<=tonumber(redis.call('TIME')[1]) then
            redis.call('DEL',KEYS[1]); return 0
        end
        local current=redis.call('HGET',KEYS[1],'refresh_hash')
        if current==ARGV[1] then
            redis.call('HSET',KEYS[1],'used:'..ARGV[1],'1','refresh_hash',ARGV[2]); return 1
        end
        if redis.call('HEXISTS',KEYS[1],'used:'..ARGV[1])==1 then redis.call('DEL',KEYS[1]) end
        return 0
    "#,
    )
    .key(session_key(sid))
    .key(user_key(uid))
    .arg(hash(token))
    .arg(hash(&next))
    .invoke_async(&mut conn)
    .await?;
    Ok((result == 1).then_some(body))
}
/// Idempotent logout using a refresh credential, including a consumed rotation
/// token. This remains usable when the short-lived access token has expired.
pub async fn revoke(body: Result<Json<Refresh>, JsonRejection>) -> Response {
    let Ok(Json(input)) = body else { return failure(StatusCode::BAD_REQUEST); };
    if input.refresh_token.len() != 96 || !input.refresh_token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return failure(StatusCode::BAD_REQUEST);
    }
    let result = async {
        let mut conn = connection().await?;
        let sid = &input.refresh_token[..32];
        let _: i32 = redis::Script::new(r#"
            local current=redis.call('HGET',KEYS[1],'refresh_hash')
            if current==ARGV[1] or redis.call('HEXISTS',KEYS[1],'used:'..ARGV[1])==1 then
                redis.call('DEL',KEYS[1])
            end
            return 1
        "#).key(session_key(sid)).arg(hash(&input.refresh_token)).invoke_async(&mut conn).await?;
        Ok::<_, Error>(())
    }.await;
    match result {
        Ok(()) => response(StatusCode::OK,json!({"revoked":true})),
        Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE),
    }
}

pub async fn logout(Extension(identity): Extension<Identity>) -> Response {
    let result = async {
        let mut conn = connection().await?;
        let _: usize = conn.del(session_key(&identity.session_id)).await?;
        Ok::<_, Error>(())
    }
    .await;
    match result {
        Ok(()) => response(StatusCode::OK, json!({"revoked":true})),
        Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE),
    }
}
pub async fn logout_all(Extension(identity): Extension<Identity>) -> Response {
    let result = async {
        let mut conn = connection().await?;
        let generation = nonce()?;
        let _: () = conn
            .set_ex(
                user_key(identity.user_id),
                generation,
                REFRESH_LIFETIME_SECONDS,
            )
            .await?;
        Ok::<_, Error>(())
    }
    .await;
    match result {
        Ok(()) => response(StatusCode::OK, json!({"revoked":true})),
        Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[cfg(test)]
mod refresh_window_tests {
    use super::*;
    fn time(date: &str) -> u64 {
        chrono::NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H:%M:%S")
            .unwrap().and_utc().timestamp() as u64
    }
    fn record(date: &str) -> HashMap<String, String> {
        let issued = time(date);
        HashMap::from([("issued_at".into(), issued.to_string()),
            ("expires_at".into(), refresh_deadline(issued).unwrap().to_string())])
    }
    #[test]
    fn calendar_window_and_exact_four_am_cutoff() {
        let session = record("2026-12-17 10:00:00");
        for date in ["2026-12-17 10:00:00", "2026-12-17 23:59:59", "2026-12-18 00:00:00", "2026-12-18 03:59:59"] {
            assert!(refresh_window_valid(&session,time(date)), "{date}");
        }
        for date in ["2026-12-17 09:59:59", "2026-12-18 04:00:00", "2026-12-18 04:00:01", "2026-12-19 01:00:00"] {
            assert!(!refresh_window_valid(&session,time(date)), "{date}");
        }
    }
    #[test]
    fn midnight_month_year_and_leap_day_boundaries() {
        for (issued,expiry) in [
            ("2026-12-17 00:00:00","2026-12-18 04:00:00"),
            ("2026-12-17 23:59:59","2026-12-18 04:00:00"),
            ("2026-12-31 23:59:59","2027-01-01 04:00:00"),
            ("2028-02-28 23:59:59","2028-02-29 04:00:00"),
            ("2028-02-29 23:59:59","2028-03-01 04:00:00"),
        ] {assert_eq!(refresh_deadline(time(issued)),Some(time(expiry)));}
    }
    #[test]
    fn legacy_future_and_extended_sessions_rejected() {
        let now=time("2026-12-17 10:00:00");
        assert!(!refresh_window_valid(&HashMap::new(),now));
        assert!(!refresh_window_valid(&record("2026-12-18 01:00:00"),now));
        let mut legacy=record("2026-12-17 10:00:00");legacy.remove("issued_at");
        assert!(!refresh_window_valid(&legacy,now));
        let mut extended=record("2026-12-17 10:00:00");
        extended.insert("expires_at".into(),time("2026-12-20 04:00:00").to_string());
        assert!(!refresh_window_valid(&extended,now));
    }
}
