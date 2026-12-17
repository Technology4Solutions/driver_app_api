//! Session authentication, business boundaries and signed queue context.
use crate::{
    auth,
    auth_sessions::{self, Identity},
    device_status::Config,
};
use axum::{
    body::{to_bytes, Body},
    extract::{DefaultBodyLimit, Request},
    http::{header, StatusCode},
    middleware::Next,
    response::Response,
};
use serde_json::Value;
use sqlx::MySqlPool;
use std::sync::Arc;
use tower::{Layer, ServiceExt};
const CONTEXT: &str = "_driver_api_auth";
const BODY_LIMIT: usize = crate::json_body::MAX_JSON_BODY_BYTES;

pub(crate) async fn guard(mut request: Request, next: Next) -> Response {
    if request
        .headers()
        .get_all(header::AUTHORIZATION)
        .iter()
        .count()
        != 1
    {
        return auth_sessions::failure(StatusCode::UNAUTHORIZED);
    }
    // Only the password-recovery email request accepts the shared API login.
    // This never creates a driver identity or opens other protected endpoints.
    if crate::password_recovery::is_recovery_path(request.uri().path()) {
        let basic = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .get(..6)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("Basic "))
            });
        if basic {
            let accepted = request
                .extensions()
                .get::<crate::password_recovery::RecoveryCredentials>()
                .is_some_and(|credentials| credentials.accepts(request.headers()));
            return if accepted {
                next.run(request).await
            } else {
                auth_sessions::failure(StatusCode::FORBIDDEN)
            };
        }
    }
    let Some(config) = request.extensions().get::<Arc<Config>>().cloned() else {
        return auth_sessions::failure(StatusCode::SERVICE_UNAVAILABLE);
    };
    let Some(identity) = auth::identity(&config, request.headers()) else {
        return auth_sessions::failure(StatusCode::UNAUTHORIZED);
    };
    let Some(pool) = request.extensions().get::<MySqlPool>().cloned() else {
        return auth_sessions::failure(StatusCode::SERVICE_UNAVAILABLE);
    };
    match auth_sessions::active(&pool, &identity).await {
        Ok(true) => (),
        Ok(false) => return auth_sessions::failure(StatusCode::UNAUTHORIZED),
        Err(_) => return auth_sessions::failure(StatusCode::SERVICE_UNAVAILABLE),
    }
    request.extensions_mut().insert(identity.clone());
    if request.uri().path().starts_with("/api/auth/") {
        return next.run(request).await;
    }
    // Inspect every batch item before any handler can write or publish. Keep the
    // original bytes for legacy handlers (including their JSON error envelopes).
    let (parts, original) = request.into_parts();
    let bytes = match to_bytes(original, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return auth_sessions::failure(StatusCode::PAYLOAD_TOO_LARGE),
    };
    if let Ok(body) = serde_json::from_slice::<Value>(&bytes) {
        let student_scope = matches!(parts.uri.path().strip_prefix("/school_bus_cloud").unwrap_or(parts.uri.path()),
            "/Users/allUsersWithFilterForDevice" | "/Users/createUser" | "/Users/createStakeholderUser");
        match crate::business_access::allowed_for_request(&pool, identity.user_id, &body, student_scope).await {
            Ok(true) => (),
            Ok(false) => {
                tracing::warn!(path = %parts.uri.path(), user_id = identity.user_id, "Request rejected by business authorization");
                return auth_sessions::failure(StatusCode::FORBIDDEN);
            }
            Err(error) => {
                tracing::error!(%error, "Business authorization unavailable");
                return auth_sessions::failure(StatusCode::SERVICE_UNAVAILABLE);
            }
        }
    }
    let request = Request::from_parts(parts, Body::from(bytes));
    // These synchronous legacy handlers do not publish queue messages. Preserve
    // their JSON/header error envelopes and acceptance of raw JSON with form headers.
    if matches!(
        request.uri().path(),
        "/Referral/save"
            | "/school_bus_cloud/Referral/save"
            | "/Referral/edit"
            | "/school_bus_cloud/Referral/edit"
            | "/Referral/listForDriver"
            | "/school_bus_cloud/Referral/listForDriver"
            | "/Referral/detail"
            | "/school_bus_cloud/Referral/detail"
            | "/Referral/listBehaviorItems"
            | "/school_bus_cloud/Referral/listBehaviorItems"
            | "/employee_attendance/EmployeeAttendance/save"
            | "/school_bus_cloud/employee_attendance/EmployeeAttendance/save"
            | "/EmployeeAttendance/save"
            | "/school_bus_cloud/EmployeeAttendance/save"
            | "/seating_chart/SeatingChart/sync"
            | "/school_bus_cloud/seating_chart/SeatingChart/sync"
            | "/Inspection/uploadPhoto"
            | "/school_bus_cloud/Inspection/uploadPhoto"
            | "/Referral/uploadPhoto"
            | "/school_bus_cloud/Referral/uploadPhoto"
            | "/Users/uploadAPictureFromDevice"
            | "/school_bus_cloud/Users/uploadAPictureFromDevice"
            | "/RFID/lookupIfIsAvailableRFIDCard"
            | "/school_bus_cloud/RFID/lookupIfIsAvailableRFIDCard"
            | "/RFID/resetAnRfidCardFromSystem"
            | "/school_bus_cloud/RFID/resetAnRfidCardFromSystem"
            | "/RFID/validateRFIDCard"
            | "/school_bus_cloud/RFID/validateRFIDCard"
            | "/RFID/saveRFIDInformation"
            | "/school_bus_cloud/RFID/saveRFIDInformation"
            | "/Biometric/biometricAccess"
            | "/school_bus_cloud/Biometric/biometricAccess"
            | "/Users/allUsersWithFilterForDevice"
            | "/school_bus_cloud/Users/allUsersWithFilterForDevice"
            | "/UserAccess/validateAccessInDevice"
            | "/school_bus_cloud/UserAccess/validateAccessInDevice"
            | "/RecoveryPassword/sendEmailRecoverPass"
            | "/school_bus_cloud/RecoveryPassword/sendEmailRecoverPass"
            | "/Users/createStakeholderUser"
            | "/school_bus_cloud/Users/createStakeholderUser"
            | "/Users/createUser"
            | "/school_bus_cloud/Users/createUser"
            | "/StudentNoticeFlag/syncForDevice"
            | "/school_bus_cloud/StudentNoticeFlag/syncForDevice"
            | "/device/Bus/changeNumber"
            | "/school_bus_cloud/device/Bus/changeNumber"
            | "/Business/allBusinessWorkers"
            | "/school_bus_cloud/Business/allBusinessWorkers"
            | "/device/Users/getStudentGuardianContact"
            | "/school_bus_cloud/device/Users/getStudentGuardianContact"
            | "/Routes/getRouteInformationById"
            | "/school_bus_cloud/Routes/getRouteInformationById"
            | "/device/Device/associateRoutesToDevice"
            | "/school_bus_cloud/device/Device/associateRoutesToDevice"
            | "/device/Device/downloadLimitedRoutes"
            | "/school_bus_cloud/device/Device/downloadLimitedRoutes"
            | "/device/Users/getStudentRouteStopAssignments"
            | "/school_bus_cloud/device/Users/getStudentRouteStopAssignments"
            | "/device/DeviceStatus/reportOffLineDeviceLocations"
            | "/school_bus_cloud/device/DeviceStatus/reportOffLineDeviceLocations"
            | "/Synchro/synchronizeDeviceAccess"
            | "/school_bus_cloud/Synchro/synchronizeDeviceAccess"
            | "/Synchro/synchronizeAccess"
            | "/school_bus_cloud/Synchro/synchronizeAccess"
            | "/ReaXiumDevice/downloadDeviceConfiguration"
            | "/school_bus_cloud/ReaXiumDevice/downloadDeviceConfiguration"
            | "/device/Device/config"
            | "/school_bus_cloud/device/Device/config"
    ) {
        return next.run(request).await;
    }
    let namespace = namespace(request.uri().path());
    let (mut parts, body) = request.into_parts();
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return auth_sessions::failure(StatusCode::PAYLOAD_TOO_LARGE),
    };
    let mut body: Value = match serde_json::from_slice(&bytes) {
        Ok(body) => body,
        Err(_) => return auth_sessions::failure(StatusCode::BAD_REQUEST),
    };
    if !body.is_object() {
        return auth_sessions::failure(StatusCode::BAD_REQUEST);
    }
    // Bind the trusted identity to this exact payload before handing it to a publisher.
    if stamp(&mut body, &identity, namespace, &config.jwt_secret).is_err() {
        return auth_sessions::failure(StatusCode::SERVICE_UNAVAILABLE);
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    let stamped = body.to_string();
    // The original body was bounded above. Internal signing metadata must not
    // make an otherwise valid 16 MiB request fail the downstream JSON extractor.
    let service = DefaultBodyLimit::max(stamped.len()).layer(next);
    match service
        .oneshot(Request::from_parts(parts, Body::from(stamped)))
        .await
    {
        Ok(response) => response,
        Err(never) => match never {},
    }
}
fn namespace(path: &str) -> &'static str {
    if path.contains("/DeviceStatus/") {
        "DeviceStatus"
    } else if path.contains("/DeviceAccess/") {
        "BulkUserAccess"
    } else if path.contains("/saveDeviceTrafficAttendance") {
        "Device"
    } else if path.contains("/saveTrafficAttendance") {
        "TrafficAttendance"
    } else if path.contains("/UserAccess/") {
        "UserAccess"
    } else if path.contains("/Alarm/") {
        "Notification"
    } else {
        "DeviceTraffic"
    }
}

type Error = Box<dyn std::error::Error + Send + Sync>;
#[derive(serde::Serialize, serde::Deserialize)]
struct QueueClaims {
    identity: Identity,
    namespace: String,
    digest: String,
    iss: String,
    aud: String,
    exp: u64,
}
fn payload_digest(body: &Value) -> Result<String, Error> {
    let mut payload = body.clone();
    payload
        .as_object_mut()
        .ok_or("invalid queue body")?
        .remove(CONTEXT);
    Ok(auth_sessions::hash(&serde_json::to_string(&payload)?))
}
pub(crate) fn stamp(
    body: &mut Value,
    identity: &Identity,
    namespace: &str,
    secret: &str,
) -> Result<(), Error> {
    if secret.len() < 32 {
        return Err("missing queue signing key".into());
    }
    let claims = QueueClaims {
        identity: identity.clone(),
        namespace: namespace.into(),
        digest: payload_digest(body)?,
        iss: "driver_app_api".into(),
        aud: "driver_app_api_queue".into(),
        exp: jsonwebtoken::get_current_timestamp() + auth_sessions::REFRESH_LIFETIME_SECONDS,
    };
    let token = jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(secret.as_bytes()),
    )?;
    body[CONTEXT] = Value::String(token);
    Ok(())
}
fn verified_context(body: &Value, secret: &str) -> Result<QueueClaims, Error> {
    if secret.len() < 32 {
        return Err("missing queue verification key".into());
    }
    let token = body[CONTEXT]
        .as_str()
        .ok_or("missing signed queue context")?;
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::HS256);
    validation.leeway = 0;
    validation.set_issuer(&["driver_app_api"]);
    validation.set_audience(&["driver_app_api_queue"]);
    let claims = jsonwebtoken::decode::<QueueClaims>(
        token,
        &jsonwebtoken::DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )?
    .claims;
    if claims.digest != payload_digest(body)? {
        return Err("queue payload signature mismatch".into());
    }
    Ok(claims)
}
pub(crate) fn copy_context(source: &Value, target: &mut Value, secret: &str) -> Result<(), Error> {
    let claims = verified_context(source, secret)?;
    stamp(target, &claims.identity, &claims.namespace, secret)
}
pub(crate) async fn queued(
    pool: &MySqlPool,
    body: &Value,
    namespaces: &[&str],
) -> Result<(), Error> {
    let secret = std::env::var("REAXIUM_API_JWT_SECRET")?;
    let claims = verified_context(body, &secret)?;
    if !namespaces.contains(&claims.namespace.as_str()) {
        return Err("wrong authorization namespace".into());
    }
    if !auth_sessions::active(pool, &claims.identity).await? {
        return Err("revoked queued session".into());
    }
    if !crate::business_access::allowed(pool, claims.identity.user_id, body).await? {
        return Err("queued device/business outside authenticated user's business".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn queue_signatures_bind_the_payload_and_survive_server_normalization() {
        let secret = "queue-test-signing-secret-at-least-32-bytes";
        let identity = Identity {
            user_id: 42,
            session_id: "session".into(),
        };
        let mut source =
            json!({"ReaxiumParameters":{"BulkUserAccess":[{"device_id":"935","user_id":"1"}]}});
        stamp(&mut source, &identity, "BulkUserAccess", secret).unwrap();
        assert!(verified_context(&source, secret).is_ok());
        assert!(verified_context(&source, "wrong-queue-key-at-least-32-bytes").is_err());
        let mut target = json!({"ReaxiumParameters":{"BulkUserAccess":[{"device_id":935,"user_id":1}]},"abulk":true});
        copy_context(&source, &mut target, secret).unwrap();
        assert_eq!(
            verified_context(&target, secret).unwrap().identity.user_id,
            42
        );
        target["ReaxiumParameters"]["BulkUserAccess"][0]["device_id"] = json!(936);
        assert!(verified_context(&target, secret).is_err());
        assert!(copy_context(&target, &mut source, secret).is_err());
    }
}
