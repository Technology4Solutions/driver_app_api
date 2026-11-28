use device_api::device_status::Config;
use std::time::Duration;

pub fn support_token(_username: &str, _password: &str) -> String {
    let config = Config {
        jwt_secret: "test-signing-secret-at-least-32-bytes".into(),
        dispatcher_username: "dispatcher".into(),
        dispatcher_password: "password".into(),
        broadcast_enabled: false,
        broadcast_endpoint: String::new(),
        broadcast_timeout: Duration::from_secs(1),
    };
    format!(
        "Bearer {}",
        device_api::auth::issue_token(&config, "42", "test-session").unwrap()
    )
}

// Session validation now precedes payload handling. A signed JWT alone must never
// reach an endpoint when session storage is unavailable.
pub async fn assert_session_storage_required(paths: &[&str]) {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
        Extension,
    };
    use std::sync::Arc;
    use tower::ServiceExt;
    let config = Config {
        jwt_secret: "test-signing-secret-at-least-32-bytes".into(),
        dispatcher_username: String::new(),
        dispatcher_password: String::new(),
        broadcast_enabled: false,
        broadcast_endpoint: String::new(),
        broadcast_timeout: Duration::from_secs(1),
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .acquire_timeout(Duration::from_millis(20))
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    let app = device_api::router(device_api::telemetry::Metrics::new().unwrap())
        .layer(Extension(Arc::new(config)))
        .layer(Extension(pool));
    for path in paths {
        for authenticated in [false, true] {
            let mut request = Request::post(*path).header("content-type", "application/json");
            if authenticated {
                request = request.header("authorization", support_token("test", "test"));
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::from("{")).unwrap())
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                if authenticated {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::UNAUTHORIZED
                },
                "{path}"
            );
        }
    }
}
