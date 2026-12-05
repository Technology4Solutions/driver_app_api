pub mod legacy_zmq;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sqlx::MySqlPool;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::broadcast;

pub const CHANNEL_PREFIX: &str = "CHANNEL_REAXIUM_SCHOOL_BUSINESS_";

#[derive(Clone, Debug)]
pub struct Event {
    pub channel: String,
    pub content: Value,
}

#[derive(Clone)]
pub struct AppState {
    pub pool: MySqlPool,
    pub events: broadcast::Sender<Event>,
    pub shutdown: tokio::sync::watch::Sender<bool>,
    credentials: Arc<(String, String)>,
}

impl AppState {
    pub fn new(pool: MySqlPool, username: String, password: String) -> Self {
        let (events, _) = broadcast::channel(1024);
        let (shutdown, _) = tokio::sync::watch::channel(false);
        Self {
            pool,
            events,
            shutdown,
            credentials: Arc::new((username, password)),
        }
    }
}

pub fn http_router(state: AppState) -> Router {
    Router::new()
        .route("/WebSocketPusher/dispatch", post(dispatch))
        .route("/school_bus_cloud/WebSocketPusher/dispatch", post(dispatch))
        .route("/health", get(|| async { "ok" }))
        .route("/ready", get(ready))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .with_state(state)
}

pub fn websocket_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(upgrade))
        .route("/sb_wss/", get(upgrade))
        .route("/sb_wss", get(upgrade))
        .with_state(state)
}

async fn ready(State(state): State<AppState>) -> StatusCode {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => StatusCode::OK,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn reply(status: StatusCode, code: i32, message: &str) -> Response {
    (
        status,
        Json(json!({"ReaxiumResponse": {"code": code, "message": message, "object": null}})),
    )
        .into_response()
}

fn authenticated(headers: &HeaderMap, state: &AppState) -> bool {
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
    else {
        return false;
    };
    let Some((scheme, encoded)) = value.split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("basic") {
        return false;
    }
    let Ok(bytes) = STANDARD.decode(encoded) else {
        return false;
    };
    let expected = format!("{}:{}", state.credentials.0, state.credentials.1);
    // Compare the entire credential without stopping at the first mismatching byte.
    if bytes.len() != expected.len() {
        return false;
    }
    bytes
        .iter()
        .zip(expected.as_bytes())
        .fold(0u8, |diff, (a, b)| diff | (a ^ b))
        == 0
}

async fn dispatch(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !authenticated(&headers, &state) {
        let mut response = reply(StatusCode::UNAUTHORIZED, 1, "Invalid authentication");
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            "Basic realm=\"dispatcher\"".parse().unwrap(),
        );
        return response;
    }
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return reply(StatusCode::BAD_REQUEST, 1, "Invalid JSON");
    };
    let Some(mut content) = body
        .pointer("/ReaxiumParameters/WebSocketPusher/content")
        .filter(|c| c.is_object())
        .cloned()
    else {
        return reply(StatusCode::BAD_REQUEST, 1, "content must be an object");
    };
    let device_id = content["device_id"]
        .as_i64()
        .or_else(|| content["device_id"].as_str().and_then(|s| s.parse().ok()));
    let Some(device_id) = device_id.filter(|id| *id > 0) else {
        return reply(
            StatusCode::BAD_REQUEST,
            1,
            "content.device_id must be a positive integer",
        );
    };
    match recipient_channels(&state.pool, device_id).await {
        Ok(Some(channels)) => {
            content["channels"] = json!(channels);
            for channel in channels {
                // No receivers means there are no connected dashboards, not a dispatch failure.
                let _ = state.events.send(Event {
                    channel,
                    content: content.clone(),
                });
            }
            reply(StatusCode::OK, 0, "SUCCESSFUL REQUEST")
        }
        Ok(None) => reply(
            StatusCode::UNPROCESSABLE_ENTITY,
            1,
            "Device has no traffic record",
        ),
        Err(error) => {
            tracing::error!(%error, device_id, "recipient lookup failed");
            reply(
                StatusCode::SERVICE_UNAVAILABLE,
                1,
                "Unable to resolve recipients",
            )
        }
    }
}

pub async fn recipient_channels(
    pool: &MySqlPool,
    device_id: i64,
) -> Result<Option<Vec<String>>, sqlx::Error> {
    let route: Option<(Option<i64>,)> = sqlx::query_as(
        "SELECT id_route FROM device_traffic WHERE device_id = ? ORDER BY traffic_date DESC LIMIT 1"
    ).bind(device_id).fetch_optional(pool).await?;
    let Some((route,)) = route else {
        return Ok(None);
    };
    let ids: Vec<(i64,)> = sqlx::query_as(
        "SELECT DISTINCT u.business_id FROM routes r \
         INNER JOIN route_users ru ON r.id_route = ru.id_route \
         INNER JOIN users u ON ru.user_id = u.user_id WHERE r.id_route = ? \
         UNION SELECT DISTINCT br.business_id FROM routes r \
         INNER JOIN business_routes br ON r.id_route = br.id_route WHERE r.id_route = ? \
         UNION SELECT business_id FROM business WHERE business_type_id = 3",
    )
    .bind(route)
    .bind(route)
    .fetch_all(pool)
    .await?;
    let mut channels: Vec<_> = ids
        .into_iter()
        .map(|(id,)| format!("{CHANNEL_PREFIX}{id}"))
        .collect();
    channels.sort();
    Ok(Some(channels))
}

async fn upgrade(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.protocols(["wamp"])
        .max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |socket| session(socket, state))
        .into_response()
}

fn valid_channel(channel: &str) -> bool {
    channel
        .strip_prefix(CHANNEL_PREFIX)
        .and_then(|id| id.parse::<u64>().ok())
        .is_some_and(|id| id > 0)
}

async fn send(socket: &mut WebSocket, value: Value) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_secs(5),
            socket.send(Message::Text(value.to_string().into()))
        )
        .await,
        Ok(Ok(()))
    )
}

// WAMP v1: welcome=0, prefix=1, subscribe=5, unsubscribe=6, event=8.
async fn session(mut socket: WebSocket, state: AppState) {
    let mut receiver = state.events.subscribe();
    let mut shutdown = state.shutdown.subscribe();
    if *shutdown.borrow() {
        return;
    }
    let connection_id = uuid::Uuid::new_v4().to_string();
    tracing::info!(%connection_id, "WebSocket connected");
    if !send(
        &mut socket,
        json!([0, connection_id, 1, "driver-ws-dispacher/0.1"]),
    )
    .await
    {
        tracing::warn!(%connection_id, "WebSocket disconnected: welcome delivery failed");
        return;
    }
    let mut topics = HashSet::new();
    let mut prefixes = HashMap::<String, String>::new();
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(Value::Array(frame)) = serde_json::from_str::<Value>(&text) else { break };
                        match frame.first().and_then(Value::as_u64) {
                            Some(1) if frame.len() == 3 && prefixes.len() < 64 => {
                                let (Some(prefix), Some(uri)) = (frame[1].as_str(), frame[2].as_str()) else { break };
                                prefixes.insert(prefix.to_string(), uri.to_string());
                            }
                            Some(kind @ (5 | 6)) if frame.len() == 2 => {
                                let Some(topic) = frame[1].as_str() else { break };
                                let topic = match topic.split_once(':') {
                                    Some((prefix, suffix)) if prefixes.contains_key(prefix) => format!("{}{suffix}", prefixes[prefix]),
                                    _ => topic.to_string(),
                                };
                                if !valid_channel(&topic) { break; }
                                if kind == 5 {
                                    if topics.len() >= 64 && !topics.contains(&topic) { break; }
                                    if topics.insert(topic.clone()) {
                                        tracing::info!(%connection_id, channel = %topic, "WebSocket subscribed");
                                    }
                                } else if topics.remove(&topic) {
                                    tracing::info!(%connection_id, channel = %topic, "WebSocket unsubscribed");
                                }
                            }
                            // This is a subscription-only service: reject RPC and client publishing.
                            _ => break,
                        }
                    }
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                    _ => break,
                }
            }
            event = receiver.recv() => {
                match event {
                    Ok(event) if topics.contains(&event.channel) => {
                        let payload = json!({"channel": event.channel, "content": event.content});
                        if !send(&mut socket, json!([8, event.channel, payload])).await { break; }
                    }
                    Ok(_) => {}
                    // Disconnect slow clients instead of silently skipping updates.
                    Err(_) => break,
                }
            }
        }
    }
    tracing::info!(%connection_id, subscriptions = topics.len(), "WebSocket disconnected");
    let _ = tokio::time::timeout(Duration::from_secs(2), socket.send(Message::Close(None))).await;
}
