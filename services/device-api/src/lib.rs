mod business_access;
mod queue_recovery;
mod access_control;
pub mod biometric;
pub mod auth;
mod auth_sessions;
pub mod bus_change;
pub mod business_workers;
pub mod database;
pub mod device_access;
pub mod device_attendance;
pub mod employee_attendance;
pub mod device_configuration;
pub mod device_login;
pub mod device_route_associations;
pub mod device_status;
pub mod device_sync;
pub mod device_traffic;
pub mod device_user_search;
pub mod guardian_contacts;
pub mod inspection_photo;
mod json_body;
pub mod limited_routes;
pub mod offline_locations;
pub mod password_recovery;
pub mod referral_photo;
pub mod referrals;
pub mod route_information;
pub mod rfid;
pub mod seating_chart_sync;
pub mod student_assignments;
pub mod student_notice_flags;
pub mod telemetry;
pub mod traffic_attendance;
pub mod user_access;
pub mod user_creation;
pub mod user_photo;

use axum::{middleware, routing::get, Extension, Router};
use telemetry::Metrics;
use tower_http::trace::TraceLayer;

pub fn router(metrics: Metrics) -> Router {
    Router::new()
        .route(
            "/seating_chart/SeatingChart/sync",
            axum::routing::post(seating_chart_sync::sync),
        )
        .route(
            "/school_bus_cloud/seating_chart/SeatingChart/sync",
            axum::routing::post(seating_chart_sync::sync),
        )
        .route(
            "/Inspection/uploadPhoto",
            axum::routing::post(inspection_photo::upload),
        )
        .route(
            "/school_bus_cloud/Inspection/uploadPhoto",
            axum::routing::post(inspection_photo::upload),
        )
        .route(
            "/Referral/uploadPhoto",
            axum::routing::post(referral_photo::upload),
        )
        .route(
            "/school_bus_cloud/Referral/uploadPhoto",
            axum::routing::post(referral_photo::upload),
        )
        .route(
            "/Users/uploadAPictureFromDevice",
            axum::routing::post(user_photo::upload),
        )
        .route(
            "/school_bus_cloud/Users/uploadAPictureFromDevice",
            axum::routing::post(user_photo::upload),
        )
        .route(
            "/RFID/lookupIfIsAvailableRFIDCard",
            axum::routing::post(rfid::lookup_available_card),
        )
        .route(
            "/school_bus_cloud/RFID/lookupIfIsAvailableRFIDCard",
            axum::routing::post(rfid::lookup_available_card),
        )
        .route(
            "/RFID/resetAnRfidCardFromSystem",
            axum::routing::post(rfid::reset_card),
        )
        .route(
            "/school_bus_cloud/RFID/resetAnRfidCardFromSystem",
            axum::routing::post(rfid::reset_card),
        )
        .route(
            "/RFID/validateRFIDCard",
            axum::routing::post(rfid::validate_card),
        )
        .route(
            "/school_bus_cloud/RFID/validateRFIDCard",
            axum::routing::post(rfid::validate_card),
        )
        .route(
            "/RFID/saveRFIDInformation",
            axum::routing::post(rfid::save_information),
        )
        .route(
            "/school_bus_cloud/RFID/saveRFIDInformation",
            axum::routing::post(rfid::save_information),
        )
        .route(
            "/Biometric/biometricAccess",
            axum::routing::post(biometric::access),
        )
        .route(
            "/school_bus_cloud/Biometric/biometricAccess",
            axum::routing::post(biometric::access),
        )
        .route(
            "/Users/allUsersWithFilterForDevice",
            axum::routing::post(device_user_search::search),
        )
        .route(
            "/school_bus_cloud/Users/allUsersWithFilterForDevice",
            axum::routing::post(device_user_search::search),
        )
        .route(
            "/UserAccess/validateAccessInDevice",
            axum::routing::post(device_login::validate),
        )
        .route(
            "/school_bus_cloud/UserAccess/validateAccessInDevice",
            axum::routing::post(device_login::validate),
        )
        .route(
            "/RecoveryPassword/sendEmailRecoverPass",
            axum::routing::post(password_recovery::send),
        )
        .route(
            "/school_bus_cloud/RecoveryPassword/sendEmailRecoverPass",
            axum::routing::post(password_recovery::send),
        )
        .route(
            "/Users/createStakeholderUser",
            axum::routing::post(user_creation::create_stakeholder),
        )
        .route(
            "/school_bus_cloud/Users/createStakeholderUser",
            axum::routing::post(user_creation::create_stakeholder),
        )
        .route(
            "/Users/createUser",
            axum::routing::post(user_creation::create),
        )
        .route(
            "/school_bus_cloud/Users/createUser",
            axum::routing::post(user_creation::create),
        )
        .route(
            "/StudentNoticeFlag/syncForDevice",
            axum::routing::post(student_notice_flags::sync),
        )
        .route(
            "/school_bus_cloud/StudentNoticeFlag/syncForDevice",
            axum::routing::post(student_notice_flags::sync),
        )
        .route(
            "/device/Bus/changeNumber",
            axum::routing::post(bus_change::change),
        )
        .route(
            "/school_bus_cloud/device/Bus/changeNumber",
            axum::routing::post(bus_change::change),
        )
        .route(
            "/Business/allBusinessWorkers",
            axum::routing::post(business_workers::all),
        )
        .route(
            "/school_bus_cloud/Business/allBusinessWorkers",
            axum::routing::post(business_workers::all),
        )
        .route(
            "/device/Users/getStudentGuardianContact",
            axum::routing::post(guardian_contacts::get),
        )
        .route(
            "/school_bus_cloud/device/Users/getStudentGuardianContact",
            axum::routing::post(guardian_contacts::get),
        )
        .route(
            "/Routes/getRouteInformationById",
            axum::routing::post(route_information::get),
        )
        .route(
            "/school_bus_cloud/Routes/getRouteInformationById",
            axum::routing::post(route_information::get),
        )
        .route(
            "/device/Device/associateRoutesToDevice",
            axum::routing::post(device_route_associations::associate),
        )
        .route(
            "/school_bus_cloud/device/Device/associateRoutesToDevice",
            axum::routing::post(device_route_associations::associate),
        )
        .route(
            "/device/Device/downloadLimitedRoutes",
            axum::routing::post(limited_routes::download),
        )
        .route(
            "/school_bus_cloud/device/Device/downloadLimitedRoutes",
            axum::routing::post(limited_routes::download),
        )
        .route(
            "/device/Users/getStudentRouteStopAssignments",
            axum::routing::post(student_assignments::get),
        )
        .route(
            "/school_bus_cloud/device/Users/getStudentRouteStopAssignments",
            axum::routing::post(student_assignments::get),
        )
        .route(
            "/device/DeviceStatus/reportOffLineDeviceLocations",
            axum::routing::post(offline_locations::report),
        )
        .route(
            "/school_bus_cloud/device/DeviceStatus/reportOffLineDeviceLocations",
            axum::routing::post(offline_locations::report),
        )
        .route(
            "/device/Device/config",
            axum::routing::post(device_configuration::config),
        )
        .route(
            "/school_bus_cloud/device/Device/config",
            axum::routing::post(device_configuration::config),
        )
        .route(
            "/ReaXiumDevice/downloadDeviceConfiguration",
            axum::routing::post(device_configuration::download),
        )
        .route(
            "/school_bus_cloud/ReaXiumDevice/downloadDeviceConfiguration",
            axum::routing::post(device_configuration::download),
        )
        .route(
            "/Synchro/synchronizeAccess",
            axum::routing::post(device_sync::synchronize_access),
        )
        .route(
            "/school_bus_cloud/Synchro/synchronizeAccess",
            axum::routing::post(device_sync::synchronize_access),
        )
        .route(
            "/Synchro/synchronizeDeviceAccess",
            axum::routing::post(device_sync::synchronize_device_access),
        )
        .route(
            "/school_bus_cloud/Synchro/synchronizeDeviceAccess",
            axum::routing::post(device_sync::synchronize_device_access),
        )
        .route(
            "/api/DeviceAccess/bulkUserAccess",
            axum::routing::post(device_access::bulk_user_access),
        )
        .route(
            "/device/DeviceAccess/bulkUserAccess",
            axum::routing::post(device_access::bulk_user_access),
        )
        .route(
            "/api/Device/saveTrafficAttendance",
            axum::routing::post(traffic_attendance::save),
        )
        .route(
            "/api/Device/saveDeviceTrafficAttendance",
            axum::routing::post(device_attendance::save),
        )
        .route(
            "/UserAccess/executeAnAccessOfAUserInABus",
            axum::routing::post(user_access::execute_access),
        )
        .route(
            "/school_bus_cloud/UserAccess/executeAnAccessOfAUserInABus",
            axum::routing::post(user_access::execute_access),
        )
        .route(
            "/DeviceTraffic/interruptAMergedRoute",
            axum::routing::post(device_traffic::interrupt_merged_route),
        )
        .route(
            "/school_bus_cloud/DeviceTraffic/interruptAMergedRoute",
            axum::routing::post(device_traffic::interrupt_merged_route),
        )
        .route(
            "/DeviceTraffic/endAMergedRoute",
            axum::routing::post(device_traffic::end_merged_route),
        )
        .route(
            "/school_bus_cloud/DeviceTraffic/endAMergedRoute",
            axum::routing::post(device_traffic::end_merged_route),
        )
        .route(
            "/DeviceTraffic/beginAMergeRoute",
            axum::routing::post(device_traffic::begin_merged_route),
        )
        .route(
            "/school_bus_cloud/DeviceTraffic/beginAMergeRoute",
            axum::routing::post(device_traffic::begin_merged_route),
        )
        .route(
            "/Alarm/sendManualSkippedStopNotification",
            axum::routing::post(device_traffic::send_manual_skipped_stop_notification),
        )
        .route(
            "/school_bus_cloud/Alarm/sendManualSkippedStopNotification",
            axum::routing::post(device_traffic::send_manual_skipped_stop_notification),
        )
        .route(
            "/Alarm/sendSkippedStopNotification",
            axum::routing::post(device_traffic::send_skipped_stop_notification),
        )
        .route(
            "/school_bus_cloud/Alarm/sendSkippedStopNotification",
            axum::routing::post(device_traffic::send_skipped_stop_notification),
        )
        .route(
            "/Alarm/sendNextStopNotification",
            axum::routing::post(device_traffic::send_next_stop_notification),
        )
        .route(
            "/school_bus_cloud/Alarm/sendNextStopNotification",
            axum::routing::post(device_traffic::send_next_stop_notification),
        )
        .route(
            "/Alarm/sendNotification",
            axum::routing::post(device_traffic::send_notification),
        )
        .route(
            "/school_bus_cloud/Alarm/sendNotification",
            axum::routing::post(device_traffic::send_notification),
        )
        .route(
            "/device/DeviceStatus/update",
            axum::routing::post(device_status::update),
        )
        .route(
            "/api/DeviceStatus/updateStatus",
            axum::routing::post(device_status::update),
        )
        .route(
            "/DeviceTraffic/beginARoute",
            axum::routing::post(device_traffic::begin_route),
        )
        .route(
            "/school_bus_cloud/DeviceTraffic/beginARoute",
            axum::routing::post(device_traffic::begin_route),
        )
        .route(
            "/DeviceTraffic/endARoute",
            axum::routing::post(device_traffic::end_route),
        )
        .route(
            "/school_bus_cloud/DeviceTraffic/endARoute",
            axum::routing::post(device_traffic::end_route),
        )
        .route(
            "/DeviceTraffic/interruptARoute",
            axum::routing::post(device_traffic::interrupt_route),
        )
        .route(
            "/school_bus_cloud/DeviceTraffic/interruptARoute",
            axum::routing::post(device_traffic::interrupt_route),
        )
        .route(
            "/DeviceTraffic/sendTraffic",
            axum::routing::post(device_traffic::send_traffic),
        )
        .route(
            "/school_bus_cloud/DeviceTraffic/sendTraffic",
            axum::routing::post(device_traffic::send_traffic),
        )
        .route(
            "/api/auth/logout",
            axum::routing::post(auth_sessions::logout),
        )
        .route(
            "/api/auth/logout-all",
            axum::routing::post(auth_sessions::logout_all),
        )
        .route("/employee_attendance/EmployeeAttendance/save", axum::routing::post(employee_attendance::save))
        .route("/school_bus_cloud/employee_attendance/EmployeeAttendance/save", axum::routing::post(employee_attendance::save))
        .route("/EmployeeAttendance/save", axum::routing::post(employee_attendance::save))
        .route("/school_bus_cloud/EmployeeAttendance/save", axum::routing::post(employee_attendance::save))
        .route("/Referral/save", axum::routing::post(referrals::save))
        .route("/school_bus_cloud/Referral/save", axum::routing::post(referrals::save))
        .route("/Referral/edit", axum::routing::post(referrals::edit))
        .route("/school_bus_cloud/Referral/edit", axum::routing::post(referrals::edit))
        .route("/Referral/listForDriver", axum::routing::post(referrals::list_for_driver))
        .route("/school_bus_cloud/Referral/listForDriver", axum::routing::post(referrals::list_for_driver))
        .route("/Referral/detail", axum::routing::post(referrals::detail))
        .route("/school_bus_cloud/Referral/detail", axum::routing::post(referrals::detail))
        .route("/Referral/listBehaviorItems", axum::routing::post(referrals::list_behavior_items))
        .route("/school_bus_cloud/Referral/listBehaviorItems", axum::routing::post(referrals::list_behavior_items))
        .route_layer(middleware::from_fn(access_control::guard))
        .route("/", get(|| async { "Hello, world!" }))
        .route("/api/auth/token", axum::routing::post(auth::token))
        .route("/api/auth/revoke", axum::routing::post(auth_sessions::revoke))
        .route(
            "/api/auth/refresh",
            axum::routing::post(auth_sessions::refresh),
        )
        .layer(middleware::from_fn_with_state(metrics, telemetry::observe))
        .layer(Extension(password_recovery::RecoveryCredentials::from_env()))
        .layer(axum::extract::DefaultBodyLimit::max(json_body::MAX_JSON_BODY_BYTES))
        .layer(TraceLayer::new_for_http())
}

pub fn admin_router(metrics: Metrics) -> Router {
    Router::new()
        .route("/health/live", get(|| async { "ok" }))
        .route(
            "/metrics",
            get(move || {
                let metrics = metrics.clone();
                async move {
                    metrics
                        .render()
                        .map(|body| {
                            (
                                [(
                                    axum::http::header::CONTENT_TYPE,
                                    "text/plain; version=0.0.4",
                                )],
                                body,
                            )
                        })
                        .map_err(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                }
            }),
        )
}

#[cfg(test)]
mod security_tests;
