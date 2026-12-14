//! Narrow pre-login authentication for requesting a password recovery email.
use axum::http::{header, HeaderMap};
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};

#[derive(Clone)]
pub(crate) struct RecoveryCredentials {
    username: String,
    passwords: Vec<String>,
}
pub(crate) fn is_recovery_path(path: &str) -> bool {
    matches!(
        path,
        "/RecoveryPassword/sendEmailRecoverPass"
            | "/school_bus_cloud/RecoveryPassword/sendEmailRecoverPass"
    )
}
impl RecoveryCredentials {
    pub(crate) fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).unwrap_or_default())
    }
    fn from_lookup(lookup: impl Fn(&str) -> String) -> Self {
        let first = |primary, alias| {
            let value = lookup(primary);
            if value.is_empty() {
                lookup(alias)
            } else {
                value
            }
        };
        Self {
            username: first("REAXIUM_API_USER", "REAXIUM_API_BASIC_AUTH_USERNAME"),
            passwords: [
                first("REAXIUM_API_PASSWORD", "REAXIUM_API_BASIC_AUTH_PASSWORD"),
                lookup("REAXIUM_API_PASSWORD_PREVIOUS"),
            ]
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect(),
        }
    }
    pub(crate) fn accepts(&self, headers: &HeaderMap) -> bool {
        if self.username.is_empty()
            || self.passwords.is_empty()
            || headers.get_all(header::AUTHORIZATION).iter().count() != 1
        {
            return false;
        }
        let Some(value) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
        else {
            return false;
        };
        let Some((scheme, encoded)) = value.split_once(' ') else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("Basic") {
            return false;
        }
        let Ok(decoded) = STANDARD.decode(encoded) else {
            return false;
        };
        let Ok(decoded) = String::from_utf8(decoded) else {
            return false;
        };
        let Some((username, password)) = decoded.split_once(':') else {
            return false;
        };
        // Fixed-length digests avoid comparing secret strings directly.
        let equal = |left: &str, right: &str| {
            Sha256::digest(left.as_bytes())
                .iter()
                .zip(Sha256::digest(right.as_bytes()).iter())
                .fold(0u8, |difference, (a, b)| difference | (a ^ b))
                == 0
        };
        let user_matches = equal(username, &self.username);
        let password_matches = self.passwords.iter().fold(false, |matched, accepted| {
            equal(password, accepted) | matched
        });
        user_matches & password_matches
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_vault_aliases_and_rotation_and_fails_closed() {
        let credentials = RecoveryCredentials::from_lookup(|key| match key {
            "REAXIUM_API_BASIC_AUTH_USERNAME" => "tablet".into(),
            "REAXIUM_API_BASIC_AUTH_PASSWORD" => "current:secret".into(),
            "REAXIUM_API_PASSWORD_PREVIOUS" => "previous".into(),
            _ => String::new(),
        });
        for (value, accepted) in [
            ("tablet:current:secret", true),
            ("tablet:previous", true),
            ("tablet:wrong", false),
            ("other:previous", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::AUTHORIZATION,
                format!("Basic {}", STANDARD.encode(value)).parse().unwrap(),
            );
            assert_eq!(credentials.accepts(&headers), accepted);
            assert!(!RecoveryCredentials::from_lookup(|_| String::new()).accepts(&headers));
            headers.append(header::AUTHORIZATION, "Bearer invalid".parse().unwrap());
            assert!(!credentials.accepts(&headers));
        }
    }
    #[tokio::test]
    async fn basic_opens_only_recovery_aliases_without_driver_session() {
        use axum::{
            body::Body,
            http::{Request, StatusCode},
            middleware,
            routing::post,
            Extension, Router,
        };
        use tower::ServiceExt;
        let credentials = RecoveryCredentials {
            username: "tablet".into(),
            passwords: vec!["secret".into()],
        };
        let config = crate::device_status::Config {
            jwt_secret: "test-key-at-least-thirty-two-bytes-long".into(),
            dispatcher_username: String::new(),
            dispatcher_password: String::new(),
            broadcast_enabled: false,
            broadcast_endpoint: String::new(),
            broadcast_timeout: std::time::Duration::from_secs(1),
        };
        let config = std::sync::Arc::new(config);
        let pool = sqlx::mysql::MySqlPoolOptions::new()
            .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
            .unwrap();
        for path in [
            "/RecoveryPassword/sendEmailRecoverPass",
            "/school_bus_cloud/RecoveryPassword/sendEmailRecoverPass",
            "/UserAccess/validateAccessInDevice",
            "/api/auth/logout",
        ] {
            let app = Router::new()
                .route(path, post(super::super::send))
                .route_layer(middleware::from_fn(crate::access_control::guard))
                .layer(Extension(credentials.clone()))
                .layer(Extension(pool.clone()))
                .layer(Extension(config.clone()));
            for (authorization, expected) in [
                (
                    format!("Basic {}", STANDARD.encode("tablet:secret")),
                    if is_recovery_path(path) {
                        StatusCode::OK
                    } else {
                        StatusCode::UNAUTHORIZED
                    },
                ),
                (
                    format!("Basic {}", STANDARD.encode("tablet:wrong")),
                    if is_recovery_path(path) {
                        StatusCode::FORBIDDEN
                    } else {
                        StatusCode::UNAUTHORIZED
                    },
                ),
            ] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::post(path)
                            .header("authorization", authorization)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), expected);
                if expected == StatusCode::FORBIDDEN {
                    use http_body_util::BodyExt;
                    let body = response.into_body().collect().await.unwrap().to_bytes();
                    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(
                        value,
                        serde_json::json!({"ReaxiumResponse":{"code":3,"message":"Invalid Authentication","object":[]}})
                    );
                }
            }
            let response = app
                .oneshot(Request::post(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
    }
}
