//! Cloud database login and strict HS256 bearer-token validation.
use crate::device_status::Config;
use axum::{
    extract::rejection::JsonRejection,
    http::{header, HeaderMap, StatusCode},
    response::Response,
    Extension, Json,
};
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

const ISSUER: &str = "driver_app_api";
const AUDIENCE: &str = "driver_app_api";
pub const TOKEN_LIFETIME_SECONDS: u64 = 900;
const CLOCK_LEEWAY_SECONDS: u64 = 60;

#[derive(Clone, Serialize, Deserialize)]
struct Claims {
    sub: String,
    sid: String,
    iss: String,
    aud: String,
    iat: u64,
    exp: u64,
}

#[derive(Deserialize)]
pub struct Credentials {
    username: String,
    password: String,
}

/// Issue a token for a database user after successful password verification.
pub fn issue_token(
    config: &Config,
    subject: &str,
    session_id: &str,
) -> Result<String, jsonwebtoken::errors::Error> {
    let now = jsonwebtoken::get_current_timestamp();
    encode(
        &Header::new(Algorithm::HS256),
        &Claims {
            sub: subject.into(),
            sid: session_id.into(),
            iss: ISSUER.into(),
            aud: AUDIENCE.into(),
            iat: now,
            exp: now + TOKEN_LIFETIME_SECONDS,
        },
        &EncodingKey::from_secret(config.jwt_secret.as_bytes()),
    )
}

#[cfg(test)]
fn authorized(config: &Config, headers: &HeaderMap) -> bool {
    identity(config, headers).is_some()
}

pub(crate) fn identity(
    config: &Config,
    headers: &HeaderMap,
) -> Option<crate::auth_sessions::Identity> {
    if config.jwt_secret.len() < 32 || headers.get_all(header::AUTHORIZATION).iter().count() != 1 {
        return None;
    }
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let mut validation = Validation::new(Algorithm::HS256);
    validation.leeway = CLOCK_LEEWAY_SECONDS;
    validation.validate_nbf = true;
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[AUDIENCE]);
    let claims = decode::<Claims>(
        token,
        &DecodingKey::from_secret(config.jwt_secret.as_bytes()),
        &validation,
    )
    .ok()?
    .claims;
    let now = jsonwebtoken::get_current_timestamp();
    let user_id = claims.sub.parse::<i64>().ok().filter(|id| *id > 0)?;
    if claims.sid.is_empty()
        || claims.exp <= now.saturating_sub(CLOCK_LEEWAY_SECONDS)
        || claims.iat > now.saturating_add(CLOCK_LEEWAY_SECONDS)
    {
        return None;
    }
    Some(crate::auth_sessions::Identity {
        user_id,
        session_id: claims.sid,
    })
}

/// Verify PHP PASSWORD_BCRYPT hashes, including the $2y$ prefix.
fn password_matches(password: &str, hash: &str) -> bool {
    !password.is_empty() && bcrypt::verify(password, hash.trim()).unwrap_or(false)
}

async fn authenticate(
    pool: &sqlx::MySqlPool,
    credentials: Credentials,
) -> Result<Option<(i64, i64, String)>, sqlx::Error> {
    if credentials.username.is_empty() || credentials.password.is_empty() {
        return Ok(None);
    }
    let rows: Vec<(i64, i64, Option<String>)> = sqlx::query_as(
        "SELECT a.user_id, a.user_access_data_id, a.user_hash_password FROM user_access_data a JOIN users u ON u.user_id=a.user_id WHERE a.user_login_name = ? AND a.access_type_id = 1 AND a.status_id = 1 AND u.status_id=1"
    ).bind(&credentials.username).fetch_all(pool).await?;
    // bcrypt is CPU intensive; keep it off the async executor.
    tokio::task::spawn_blocking(move || {
        rows.into_iter().find_map(|(id, credential_id, hash)| {
            hash.filter(|hash| password_matches(&credentials.password, hash))
                .map(|hash| (id, credential_id, hash))
        })
    })
    .await
    .map_err(|_| sqlx::Error::Protocol("password verification worker failed".into()))
}

pub async fn token(
    Extension(config): Extension<Arc<Config>>,
    pool: Option<Extension<sqlx::MySqlPool>>,
    body: Result<Json<Credentials>, JsonRejection>,
) -> Response {
    let result = match body {
        Err(_) => (StatusCode::BAD_REQUEST, json!({"error": "invalid_request"})),
        Ok(_) if config.jwt_secret.len() < 32 => (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "authentication_unavailable"}),
        ),
        Ok(Json(credentials)) => {
            let authenticated = match pool {
                Some(Extension(ref pool)) => authenticate(pool, credentials).await,
                None => Err(sqlx::Error::PoolClosed),
            };
            match authenticated {
                Ok(Some((user_id, credential_id, hash))) => {
                    let Some(Extension(pool)) = pool else {
                        unreachable!()
                    };
                    match crate::auth_sessions::create(
                        &pool,
                        &config,
                        user_id,
                        credential_id,
                        &hash,
                    )
                    .await
                    {
                        Ok(body) => (StatusCode::OK, body),
                        Err(_) => {
                            tracing::error!("session creation unavailable");
                            (
                                StatusCode::SERVICE_UNAVAILABLE,
                                json!({"error":"authentication_unavailable"}),
                            )
                        }
                    }
                }
                Ok(None) => (
                    StatusCode::UNAUTHORIZED,
                    json!({"error": "invalid_credentials"}),
                ),
                Err(_) => {
                    tracing::error!("authentication database lookup or verification unavailable");
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        json!({"error": "authentication_unavailable"}),
                    )
                }
            }
        }
    };
    crate::auth_sessions::response(result.0, result.1)
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};

    use tower::ServiceExt;

    fn config() -> Config {
        Config {
            jwt_secret: "test-signing-secret-at-least-32-bytes".into(),
            dispatcher_username: "dispatcher".into(),
            dispatcher_password: "password".into(),
            broadcast_enabled: false,
            broadcast_endpoint: String::new(),
            broadcast_timeout: std::time::Duration::from_secs(1),
        }
    }
    fn accepts(config: &Config, value: &str) -> bool {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, value.parse().unwrap());
        authorized(config, &headers)
    }
    #[tokio::test]
    async fn login_never_falls_back_to_environment_credentials() {
        let app = crate::router(crate::telemetry::Metrics::new().unwrap())
            .layer(Extension(Arc::new(config())));
        for (body, status) in [
            (
                r#"{"username":"api","password":"current:password"}"#,
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            ("{}", StatusCode::BAD_REQUEST),
            ("{", StatusCode::BAD_REQUEST),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::post("/api/auth/token")
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
    }
    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL and REDIS_URL pointing to disposable MySQL/Redis"]
    async fn cloud_database_login() {
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .max_connections(1)
            .connect(&std::env::var("TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        sqlx::query("CREATE TEMPORARY TABLE user_access_data (user_access_data_id BIGINT AUTO_INCREMENT PRIMARY KEY,user_id BIGINT, user_login_name VARCHAR(255), user_hash_password VARCHAR(255), access_type_id INT, status_id INT)")
            .execute(&pool).await.unwrap();
        sqlx::query("CREATE TEMPORARY TABLE users (user_id BIGINT PRIMARY KEY,status_id INT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO users VALUES (42,1)")
            .execute(&pool)
            .await
            .unwrap();

        let hash = "$2y$10$EmXR4xQ7A7rIelsn3DN5vu1VHJIITtFmffyL7Ilz6zWhfxcl.QFdq";
        for (name, hash, kind, status) in [
            ("active", hash, 1, 1),
            ("inactive", hash, 1, 2),
            ("card", hash, 2, 1),
            ("broken", "bad hash", 1, 1),
        ] {
            sqlx::query("INSERT INTO user_access_data (user_id,user_login_name,user_hash_password,access_type_id,status_id) VALUES (42, ?, ?, ?, ?)")
                .bind(name)
                .bind(hash)
                .bind(kind)
                .bind(status)
                .execute(&pool)
                .await
                .unwrap();
        }
        let app = crate::router(crate::telemetry::Metrics::new().unwrap())
            .layer(Extension(Arc::new(config())))
            .layer(Extension(pool));
        for (user, password, expected) in [
            ("active", "password", StatusCode::OK),
            ("active", "wrong", StatusCode::UNAUTHORIZED),
            ("inactive", "password", StatusCode::UNAUTHORIZED),
            ("card", "password", StatusCode::UNAUTHORIZED),
            ("broken", "password", StatusCode::UNAUTHORIZED),
            ("missing", "password", StatusCode::UNAUTHORIZED),
            ("active' OR 1=1 --", "password", StatusCode::UNAUTHORIZED),
            ("api", "current:password", StatusCode::UNAUTHORIZED),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::post("/api/auth/token")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({"username":user,"password":password}).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{user}");
        }
    }
    #[test]
    fn php_bcrypt_compatibility() {
        // PHP password_hash('password', PASSWORD_BCRYPT) compatible fixture.
        let hash = "$2y$10$EmXR4xQ7A7rIelsn3DN5vu1VHJIITtFmffyL7Ilz6zWhfxcl.QFdq";
        assert!(password_matches("password", hash));
        assert!(password_matches("password", &hash.replace("$2y$", "$2a$")));
        assert!(!password_matches("PASSWORD", hash));
        assert!(!password_matches("wrong", hash));
        assert!(!password_matches("", hash));
        assert!(!password_matches("password", "invalid"));
    }
    #[test]
    fn tolerates_small_clock_skew_but_rejects_large_skew() {
        let config = config();
        let now = jsonwebtoken::get_current_timestamp();
        for (iat, nbf, exp, expected) in [
            (now - 900, now - 900, now - 30, true),
            (now + 30, now + 30, now + 900, true),
            (now + 120, now, now + 900, false),
            (now, now + 120, now + 900, false),
            (now - 900, now - 900, now - 120, false),
        ] {
            let claims = serde_json::json!({"sub":"42", "sid":"test-session",
                "iss":ISSUER, "aud":AUDIENCE, "iat":iat, "nbf":nbf, "exp":exp});
            let token = encode(&Header::new(Algorithm::HS256), &claims,
                &EncodingKey::from_secret(config.jwt_secret.as_bytes())).unwrap();
            assert_eq!(accepts(&config, &format!("Bearer {token}")), expected);
        }
    }
    #[test]
    fn rejects_basic_tampered_expired_and_wrong_claims() {
        let config = config();
        assert!(!accepts(&config, "Basic YXBpOmN1cnJlbnQ6cGFzc3dvcmQ="));
        assert!(!accepts(&config, "Bearer invalid"));
        let token = issue_token(&config, "42", "test-session").unwrap();
        assert!(accepts(&config, &format!("bearer {token}")));
        assert!(!accepts(&config, &format!("Bearer {token}x")));
        let mut other = config.clone();
        other.jwt_secret.push('x');
        assert!(!accepts(&other, &format!("Bearer {token}")));
        let now = jsonwebtoken::get_current_timestamp();
        let good = Claims {
            sub: "42".into(),
            sid: "test-session".into(),
            iss: ISSUER.into(),
            aud: AUDIENCE.into(),
            iat: now,
            exp: now + 3600,
        };
        for variant in 0..6 {
            let mut claims = good.clone();
            match variant {
                0 => claims.exp = now - CLOCK_LEEWAY_SECONDS - 1,
                1 => claims.exp = now - CLOCK_LEEWAY_SECONDS,
                2 => claims.iss = "other".into(),
                3 => claims.aud = "other".into(),
                4 => claims.sub = String::new(),
                _ => claims.iat = now + 3600,
            }
            let token = encode(
                &Header::new(Algorithm::HS256),
                &claims,
                &EncodingKey::from_secret(config.jwt_secret.as_bytes()),
            )
            .unwrap();
            assert!(!accepts(&config, &format!("Bearer {token}")));
        }
        let token = encode(
            &Header::new(Algorithm::HS384),
            &good,
            &EncodingKey::from_secret(config.jwt_secret.as_bytes()),
        )
        .unwrap();
        assert!(!accepts(&config, &format!("Bearer {token}")));
    }
}
