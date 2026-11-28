mod broadcast;
mod cache;
mod model;
pub mod queue;
mod repository;

use crate::{device_status::response, json_body::LegacyJson};
use axum::{extract::rejection::JsonRejection, http::StatusCode, Extension, Json};
use serde_json::Value;
type Error = Box<dyn std::error::Error + Send + Sync>;

pub async fn bulk_user_access(
    _identity: Extension<crate::auth_sessions::Identity>,
    publisher: Option<Extension<queue::Publisher>>,
    Extension(config): Extension<std::sync::Arc<crate::device_status::Config>>,
    body: Result<LegacyJson, JsonRejection>,
) -> (StatusCode, Json<Value>) {
    let failure = || {
        (
            StatusCode::BAD_REQUEST,
            response(500, "Error reporting device access"),
        )
    };
    let Ok(LegacyJson(body)) = body else {
        return failure();
    };
    let Ok(events) = model::parse(&body) else {
        return failure();
    };
    let Some(Extension(publisher)) = publisher else {
        return failure();
    };
    let mut message = model::message(&events);
    if crate::access_control::copy_context(&body, &mut message, &config.jwt_secret).is_err() {
        return failure();
    }
    match publisher.publish(&message).await {
        Ok(()) => {
            tracing::info!(batch_size = events.len(), "Device Access queued");
            (StatusCode::OK, response(0, "Device Access queued"))
        }
        Err(error) => {
            tracing::error!(%error,"Error queueing Device Access");
            failure()
        }
    }
}
