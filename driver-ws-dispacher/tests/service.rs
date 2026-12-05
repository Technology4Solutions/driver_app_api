use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use driver_ws_dispacher::{http_router, websocket_router, AppState, Event, CHANNEL_PREFIX};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sqlx::mysql::MySqlPoolOptions;
use std::time::Duration;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};
use tower::ServiceExt;

fn state() -> AppState {
    let pool = MySqlPoolOptions::new()
        .connect_lazy("mysql://unused:unused@127.0.0.1:1/unused")
        .unwrap();
    AppState::new(pool, "device-api".into(), "secret".into())
}

#[tokio::test]
async fn http_rejects_unauthorized_and_invalid_payloads_without_database() {
    for (auth, body, expected) in [
        (false, "{}", StatusCode::UNAUTHORIZED),
        (true, "not json", StatusCode::BAD_REQUEST),
        (
            true,
            r#"{"ReaxiumParameters":{"WebSocketPusher":{"content":{}}}}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            true,
            r#"{"ReaxiumParameters":{"WebSocketPusher":{"content":{"device_id":-1}}}}"#,
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let mut request = Request::post("/WebSocketPusher/dispatch");
        if auth {
            request = request.header(
                "Authorization",
                format!("Basic {}", STANDARD.encode("device-api:secret")),
            );
        }
        let response = http_router(state())
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
}

async fn read<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>) -> Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

#[tokio::test]
async fn wamp_fanout_filters_channels_and_keeps_other_clients_subscribed() {
    let state = state();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/sb_wss/", listener.local_addr().unwrap());
    let router = websocket_router(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (mut a, _) = connect_async(&url).await.unwrap();
    let mut request = url.clone().into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "wamp".parse().unwrap());
    let (mut b, handshake) = connect_async(request).await.unwrap();
    assert_eq!(handshake.headers()["Sec-WebSocket-Protocol"], "wamp");
    assert_eq!(read(&mut a).await[0], 0);
    assert_eq!(read(&mut b).await[2], 1);
    let channel = format!("{CHANNEL_PREFIX}42");
    for socket in [&mut a, &mut b] {
        socket
            .send(Message::Text(json!([5, channel]).to_string().into()))
            .await
            .unwrap();
        // Ping/Pong acts as a barrier: subscribe is processed before the pong.
        socket.send(Message::Ping(vec![1].into())).await.unwrap();
        assert!(matches!(
            socket.next().await.unwrap().unwrap(),
            Message::Pong(_)
        ));
    }
    state
        .events
        .send(Event {
            channel: format!("{CHANNEL_PREFIX}99"),
            content: json!({"wrong": true}),
        })
        .unwrap();
    let content = json!({"device_id":935,"channels":[channel]});
    state
        .events
        .send(Event {
            channel: channel.clone(),
            content: content.clone(),
        })
        .unwrap();
    let expected = json!([8, channel, {"channel":channel,"content":content}]);
    assert_eq!(read(&mut a).await, expected);
    assert_eq!(read(&mut b).await, expected);
    a.send(Message::Text(json!([6, channel]).to_string().into()))
        .await
        .unwrap();
    a.send(Message::Ping(vec![2].into())).await.unwrap();
    assert!(matches!(a.next().await.unwrap().unwrap(), Message::Pong(_)));
    state
        .events
        .send(Event {
            channel: channel.clone(),
            content: json!({"next": true}),
        })
        .unwrap();
    assert_eq!(read(&mut b).await[2]["content"]["next"], true);
    assert!(tokio::time::timeout(Duration::from_millis(100), a.next())
        .await
        .is_err());
    state.shutdown.send(true).unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), b.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        Message::Close(_)
    ));
    server.abort();
}

// Run only against a disposable MySQL database: cargo test -- --ignored
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL for a disposable MySQL database"]
async fn database_routing_and_http_dispatch_preserve_business_rules() {
    let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL is required");
    // TEST_DATABASE_URL must name an empty disposable database.
    // MySQL cannot reopen a temporary table in multiple UNION branches.
    let pool = MySqlPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    for sql in [
        "CREATE TABLE device_traffic (device_id BIGINT, id_route BIGINT, traffic_date DATETIME)",
        "CREATE TABLE routes (id_route BIGINT)",
        "CREATE TABLE route_users (id_route BIGINT, user_id BIGINT)",
        "CREATE TABLE users (user_id BIGINT, business_id BIGINT)",
        "CREATE TABLE business_routes (id_route BIGINT, business_id BIGINT)",
        "CREATE TABLE business (business_id BIGINT, business_type_id INT)",
        "INSERT INTO device_traffic VALUES (935, 10, '2026-01-01'), (935, 20, '2026-01-02')",
        "INSERT INTO routes VALUES (10), (20)",
        "INSERT INTO route_users VALUES (20, 1), (20, 2), (10, 3)",
        "INSERT INTO users VALUES (1, 42), (2, 42), (3, 99)",
        "INSERT INTO business_routes VALUES (20, 42), (20, 43), (10, 99)",
        "INSERT INTO business VALUES (44, 3), (99, 1)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let state = AppState::new(pool, "device-api".into(), "secret".into());
    driver_ws_dispacher::recipient_channels(&state.pool, 935)
        .await
        .unwrap();
    let mut events = state.events.subscribe();
    let payload = json!({"ReaxiumParameters":{"WebSocketPusher":{"content":{
        "device_id":935,"id_route":10,"traffic_label":"ACCESS_TRAFFIC","channels":["caller-supplied"]
    }}}});
    let response = http_router(state.clone())
        .oneshot(
            Request::post("/WebSocketPusher/dispatch")
                .header(
                    "Authorization",
                    format!("Basic {}", STANDARD.encode("device-api:secret")),
                )
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let expected = json!([
        format!("{CHANNEL_PREFIX}42"),
        format!("{CHANNEL_PREFIX}43"),
        format!("{CHANNEL_PREFIX}44")
    ]);
    for index in 0..3 {
        let event = events.recv().await.unwrap();
        assert_eq!(event.channel, expected[index].as_str().unwrap());
        assert_eq!(event.content["channels"], expected);
        assert_eq!(event.content["traffic_label"], "ACCESS_TRAFFIC");
    }
    assert!(events.try_recv().is_err());
    assert!(driver_ws_dispacher::recipient_channels(&state.pool, 999)
        .await
        .unwrap()
        .is_none());
    for table in [
        "device_traffic",
        "routes",
        "route_users",
        "users",
        "business_routes",
        "business",
    ] {
        sqlx::query(&format!("DROP TABLE {table}"))
            .execute(&state.pool)
            .await
            .unwrap();
    }
}
